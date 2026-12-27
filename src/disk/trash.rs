//! The Trash on Linux, as the freedesktop.org Trash specification sets it out, so a deleted
//! backup can be brought back from the file manager. A folder on the home drive goes to the
//! home Trash; one on another drive, such as a USB drive, to that drive's own Trash. A folder is
//! only ever moved, never copied and deleted, so when it cannot go to a Trash it stays where it
//! is.

use super::staging::sync;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// How the problem starts when a folder's drive has no Trash this user may make or use.
pub const NO_TRASH: &str = "The drive it is on has no Trash this app may use";

/// Where a folder moved to the Trash went.
#[derive(Debug, PartialEq)]
pub struct Trashed {
    /// Its place in the Trash.
    pub place: PathBuf,
    /// In its drive's own Trash, not the home Trash: on a USB drive its room comes back only
    /// once that drive's Trash is emptied.
    pub on_its_drive: bool,
}

std::thread_local! {
    /// The home Trash a test gives in place of the user's own, on this thread.
    static TEST_HOME: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Runs `job` with `home` as the home Trash on this thread, in place of the user's own, so that
/// a test deleting a backup never fills the user's Trash. For tests only.
#[doc(hidden)]
pub fn with_home_trash<T>(home: &Path, job: impl FnOnce() -> T) -> T {
    /// Gives the thread its own Trash back when the job ends, even by a panic.
    struct Back(Option<PathBuf>);
    impl Drop for Back {
        fn drop(&mut self) {
            TEST_HOME.set(self.0.take());
        }
    }
    let _back = Back(TEST_HOME.replace(Some(home.to_path_buf())));
    job()
}

/// Moves `path` to the Trash it belongs in and says where it went.
pub fn put(path: &Path) -> Result<Trashed, String> {
    let home = TEST_HOME
        .with_borrow(Clone::clone)
        .or_else(|| home_trash(|key| std::env::var_os(key)))
        .ok_or("Your home folder cannot be found, so there is no Trash to move it to.")?;
    let uid = fs::metadata("/proc/self").map_err(|e| e.to_string())?.uid();
    put_with(path, &home, uid, &deletion_date())
}

/// [`put`], with the home Trash, the user's number and the time to note given.
pub(super) fn put_with(
    path: &Path,
    home: &Path,
    uid: u32,
    deleted: &str,
) -> Result<Trashed, String> {
    let path = path.canonicalize().map_err(|e| cannot(path, &e))?;
    let (trashes, noted) = trash_for(&path, home, uid).map_err(|e| cannot(&path, &e))?;
    let trash = first_usable(&path, &trashes, home, uid)?;
    Ok(Trashed {
        place: move_into(&path, &trash, &noted, deleted)?,
        on_its_drive: trash != home,
    })
}

/// The first of `trashes` that is this user's Trash, or can be made one. Err when none can: a
/// drive that has no place for a Trash, such as a second drive the system set up whose top
/// folder is not this user's, says so with [`NO_TRASH`].
fn first_usable(
    path: &Path,
    trashes: &[PathBuf],
    home: &Path,
    uid: u32,
) -> Result<PathBuf, String> {
    let mut last = io::Error::other("it has no Trash");
    for trash in trashes {
        // The home Trash is in the user's own folder; a drive's is checked to be theirs.
        match make_trash(trash, (trash != home).then_some(uid)) {
            Ok(()) => return Ok(trash.clone()),
            Err(e) => last = e,
        }
    }
    match last.kind() {
        io::ErrorKind::PermissionDenied if trashes.iter().all(|t| t != home) => Err(format!(
            "{NO_TRASH}, so {} could not be moved there. Nothing was deleted.",
            path.display()
        )),
        _ => Err(cannot(path, &last)),
    }
}

/// Makes the Trash `trash` with its two folders, each for this user alone. One already there is
/// used only when it is a real folder, and when `owner` is given, that user's own: a link could
/// lead anywhere, and a folder another user made in a drive's shared Trash could be read by them.
fn make_trash(trash: &Path, owner: Option<u32>) -> io::Result<()> {
    match fs::symlink_metadata(trash) {
        Ok(m) if !m.file_type().is_dir() => {
            return Err(io::Error::other("its Trash folder is not a folder"));
        }
        Ok(m) if owner.is_some_and(|uid| m.uid() != uid) => {
            return Err(io::Error::other("its Trash folder is another user's"));
        }
        _ => {}
    }
    for dir in ["files", "info"] {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(trash.join(dir))?;
    }
    Ok(())
}

/// Moves the folder at `path`, as `canonicalize` gives it, into the Trash `trash`, made by
/// [`make_trash`], with a note that it was at `noted`.
fn move_into(path: &Path, trash: &Path, noted: &[u8], deleted: &str) -> Result<PathBuf, String> {
    let name = path
        .file_name()
        .ok_or_else(|| cannot(path, &"it has no name"))?;
    // The note is made first, and never over another: it holds the name in the Trash.
    let (mut file, info, place) = reserve(trash, name).map_err(|e| cannot(path, &e))?;
    let written = file
        .write_all(trash_info(noted, deleted).as_bytes())
        .and_then(|()| sync(&file));
    if let Err(e) = written {
        let _ = fs::remove_file(&info);
        return Err(cannot(path, &e));
    }
    // Moved within its own drive, never copied: a folder that cannot be moved stays whole.
    if let Err(e) = fs::rename(path, &place) {
        let _ = fs::remove_file(&info);
        return Err(cannot(path, &e));
    }
    Ok(place)
}

/// The problem when `path` could not go to the Trash for the reason `e`.
fn cannot(path: &Path, e: &dyn std::fmt::Display) -> String {
    format!(
        "Could not move {} to the Trash: {e}. Nothing was deleted.",
        path.display()
    )
}

/// Makes the note for `name` in `trash`, under the first name free both for the note and in
/// the Trash: `name`, then `name.2`, `name.3` and so on. Gives the note, its path, and the place
/// the item is to be moved to.
fn reserve(trash: &Path, name: &std::ffi::OsStr) -> io::Result<(fs::File, PathBuf, PathBuf)> {
    for n in 1..10_000 {
        let mut taken = name.to_os_string();
        if n > 1 {
            taken.push(format!(".{n}"));
        }
        let mut note = taken.clone();
        note.push(".trashinfo");
        let (info, place) = (
            trash.join("info").join(note),
            trash.join("files").join(taken),
        );
        let made = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&info);
        match made {
            Ok(_) if place.exists() => {
                let _ = fs::remove_file(&info);
            }
            Ok(file) => return Ok((file, info, place)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("the Trash has no free name for it"))
}

/// The Trashes `path` may go to, in order, and the path its note gives: the home Trash with the
/// full path, or a drive's own Trashes with the path below the drive's top folder.
fn trash_for(path: &Path, home: &Path, uid: u32) -> io::Result<(Vec<PathBuf>, Vec<u8>)> {
    let drive = fs::symlink_metadata(path)?.dev();
    let home_drive = home
        .ancestors()
        .find_map(|p| fs::metadata(p).ok())
        .map(|m| m.dev());
    if home_drive == Some(drive) {
        return Ok((
            vec![home.to_path_buf()],
            path.as_os_str().as_bytes().to_vec(),
        ));
    }
    let top = path
        .ancestors()
        .skip(1)
        .take_while(|p| fs::metadata(p).is_ok_and(|m| m.dev() == drive))
        .last()
        .ok_or_else(|| io::Error::other("it is the top folder of its drive"))?;
    let below = path.strip_prefix(top).map_err(io::Error::other)?;
    Ok((
        drive_trashes(top, uid),
        below.as_os_str().as_bytes().to_vec(),
    ))
}

/// A drive's own Trashes, in the order the specification gives: `.Trash/<uid>` when the drive's
/// owner made a shared `.Trash` folder as it asks (a real folder, not a link, with the sticky
/// bit), then `.Trash-<uid>`, which is used when the shared one cannot be.
fn drive_trashes(top: &Path, uid: u32) -> Vec<PathBuf> {
    let shared = top.join(".Trash");
    let usable = fs::symlink_metadata(&shared)
        .is_ok_and(|m| m.file_type().is_dir() && m.mode() & 0o1000 != 0);
    let own = top.join(format!(".Trash-{uid}"));
    match usable {
        true => vec![shared.join(uid.to_string()), own],
        false => vec![own],
    }
}

/// The home Trash: `$XDG_DATA_HOME/Trash`, or `~/.local/share/Trash` when that is not set.
pub(super) fn home_trash(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let set = |key| env(key).map(PathBuf::from).filter(|p| p.is_absolute());
    let data = set("XDG_DATA_HOME").or_else(|| set("HOME").map(|h| h.join(".local").join("share")));
    data.map(|d| d.join("Trash"))
}

/// The note the specification keeps beside each item in the Trash, so the file manager can
/// put it back where it was.
fn trash_info(path: &[u8], deleted: &str) -> String {
    format!(
        "[Trash Info]\nPath={}\nDeletionDate={deleted}\n",
        encode(path)
    )
}

/// `path` with every byte but letters, digits, `/` and `-_.~` written as `%XX`, as a URL is.
pub(super) fn encode(path: &[u8]) -> String {
    path.iter()
        .map(|&b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Now, in this computer's local time, as the note gives it: `2026-12-18T09:30:00`.
fn deletion_date() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let parts = crate::export::time::local(now).or_else(|| crate::export::time::utc(now));
    parts.map_or_else(String::new, |[y, mo, d, h, mi, s]| {
        format!("{y}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    const WHEN: &str = "2026-12-18T09:30:00";

    fn backup_in(dir: &Path) -> PathBuf {
        let backup = dir.join("Pixel 8");
        fs::create_dir_all(backup.join("files/DCIM")).unwrap();
        fs::write(backup.join("files/DCIM/a.jpg"), "photo").unwrap();
        backup
    }

    #[test]
    fn a_backup_on_the_home_drive_goes_to_the_home_trash_with_a_note() {
        let dir = tempfile::tempdir().unwrap();
        let (backup, home) = (backup_in(dir.path()), dir.path().join("data/Trash"));

        let put = put_with(&backup, &home, 1000, WHEN).unwrap();

        let place = put.place;
        assert_eq!(place, home.join("files/Pixel 8"));
        assert!(!put.on_its_drive);
        assert!(!backup.exists());
        assert_eq!(
            fs::read_to_string(place.join("files/DCIM/a.jpg")).unwrap(),
            "photo"
        );
        let note = fs::read_to_string(home.join("info/Pixel 8.trashinfo")).unwrap();
        let was = encode(
            backup
                .canonicalize()
                .unwrap_or(backup)
                .as_os_str()
                .as_bytes(),
        );
        assert_eq!(
            note,
            format!("[Trash Info]\nPath={was}\nDeletionDate={WHEN}\n")
        );
    }

    #[test]
    fn a_second_backup_of_the_same_name_takes_the_next_free_name() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("data/Trash");
        put_with(&backup_in(dir.path()), &home, 1000, WHEN).unwrap();

        let place = put_with(&backup_in(dir.path()), &home, 1000, WHEN)
            .unwrap()
            .place;

        assert_eq!(place, home.join("files/Pixel 8.2"));
        assert!(home.join("info/Pixel 8.2.trashinfo").exists());
        assert!(home.join("files/Pixel 8/files/DCIM/a.jpg").exists());
    }

    #[test]
    fn the_trash_folders_are_for_this_user_alone() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("data/Trash");
        put_with(&backup_in(dir.path()), &home, 1000, WHEN).unwrap();
        for at in [home.join("files"), home.join("info")] {
            assert_eq!(fs::metadata(&at).unwrap().mode() & 0o777, 0o700, "{at:?}");
        }
        let note = home.join("info/Pixel 8.trashinfo");
        assert_eq!(fs::metadata(note).unwrap().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_backup_that_cannot_be_moved_stays_whole_and_leaves_no_note() {
        let dir = tempfile::tempdir().unwrap();
        let backup = backup_in(dir.path());
        // A Trash whose files folder is a file cannot take anything.
        let home = dir.path().join("Trash");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("files"), "not a folder").unwrap();

        let error = put_with(&backup, &home, 1000, WHEN).unwrap_err();

        assert!(error.ends_with("Nothing was deleted."), "{error}");
        assert!(backup.join("files/DCIM/a.jpg").exists());
        assert!(fs::read_dir(home.join("info")).map_or(true, |mut d| d.next().is_none()));
    }

    /// The number of the user running the tests, who owns the folders they make.
    fn me() -> u32 {
        fs::metadata("/proc/self").unwrap().uid()
    }

    #[cfg_attr(
        as_root,
        ignore = "root may write in any folder, so a drive's top folder never keeps it out"
    )]
    #[test]
    fn a_drive_whose_top_folder_is_not_ours_has_no_trash_and_keeps_the_backup() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("drive");
        let backup = backup_in(&top);
        // The drive's top folder belongs to the system: no Trash can be made in it.
        fs::set_permissions(&top, fs::Permissions::from_mode(0o555)).unwrap();

        let trashes = drive_trashes(&top, me());
        let error = first_usable(&backup, &trashes, &dir.path().join("Trash"), me());
        fs::set_permissions(&top, fs::Permissions::from_mode(0o755)).unwrap();

        let error = error.unwrap_err();
        assert!(error.starts_with(NO_TRASH), "{error}");
        assert!(error.ends_with("Nothing was deleted."), "{error}");
        assert!(backup.join("files/DCIM/a.jpg").exists());
        assert!(!top.join(format!(".Trash-{}", me())).exists());
    }

    #[test]
    fn a_missing_backup_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let error = put_with(&dir.path().join("gone"), &dir.path().join("T"), 1000, WHEN);
        assert!(error.unwrap_err().starts_with("Could not move "));
    }

    #[test]
    fn a_drive_uses_its_shared_trash_only_when_it_is_set_up_as_the_specification_asks() {
        use std::os::unix::fs::PermissionsExt;
        let top = tempfile::tempdir().unwrap();
        let own = top.path().join(".Trash-1000");
        assert_eq!(drive_trashes(top.path(), 1000), std::slice::from_ref(&own));
        let shared = top.path().join(".Trash");
        fs::create_dir(&shared).unwrap();
        // Without the sticky bit any user could empty another's Trash: it is not used.
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(drive_trashes(top.path(), 1000), std::slice::from_ref(&own));
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
        assert_eq!(drive_trashes(top.path(), 1000), [shared.join("1000"), own]);
    }

    #[test]
    fn a_shared_trash_that_cannot_be_used_gives_way_to_the_users_own() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("drive");
        let backup = backup_in(&top);
        let shared = top.join(".Trash");
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
        let (mine, own) = (
            shared.join(me().to_string()),
            top.join(format!(".Trash-{}", me())),
        );
        let home = dir.path().join("Trash");
        // A file where this user's shared Trash goes, then a link to somewhere else.
        fs::write(&mine, "x").unwrap();
        let trashes = drive_trashes(&top, me());
        assert_eq!(
            first_usable(&backup, &trashes, &home, me()),
            Ok(own.clone())
        );
        fs::remove_file(&mine).unwrap();
        std::os::unix::fs::symlink(dir.path(), &mine).unwrap();
        assert_eq!(first_usable(&backup, &trashes, &home, me()), Ok(own));
        // Its owner's: a folder another user made there is not used either.
        assert!(make_trash(&shared, Some(me() + 1)).is_err());
    }

    #[test]
    fn a_trash_that_is_a_file_is_refused() {
        let top = tempfile::tempdir().unwrap();
        let trash = top.path().join(".Trash-1000");
        fs::write(&trash, "x").unwrap();
        assert!(make_trash(&trash, None).is_err());
    }

    #[test]
    fn the_home_trash_is_in_the_user_data_folder() {
        fn env(set: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
            move |key| {
                set.iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| OsString::from(v))
            }
        }
        let trash = |at: &str| Some(PathBuf::from(at));
        let both = env(&[("XDG_DATA_HOME", "/home/ann/data"), ("HOME", "/home/ann")]);
        assert_eq!(home_trash(both), trash("/home/ann/data/Trash"));
        let home = env(&[("HOME", "/home/ann")]);
        assert_eq!(home_trash(home), trash("/home/ann/.local/share/Trash"));
        // A relative setting is not a place to trust.
        let relative = env(&[("XDG_DATA_HOME", "data"), ("HOME", "/home/ann")]);
        assert_eq!(home_trash(relative), trash("/home/ann/.local/share/Trash"));
        assert_eq!(home_trash(env(&[])), None);
    }

    #[test]
    fn a_note_writes_unusual_letters_as_a_url_does() {
        let note = trash_info("/home/ann/Pixel 8 (100%)/名".as_bytes(), WHEN);
        assert_eq!(
            note,
            format!(
                "[Trash Info]\nPath=/home/ann/Pixel%208%20%28100%25%29/%E5%90%8D\nDeletionDate={WHEN}\n"
            )
        );
    }

    #[test]
    fn a_file_address_has_no_comma_or_space_left() {
        let url = super::super::file_url(Path::new("/home/ann/Pixel 8, Jo/a.jpg"));
        assert_eq!(url, "file:///home/ann/Pixel%208%2C%20Jo/a.jpg");
    }

    #[test]
    fn the_deletion_date_has_the_shape_the_specification_gives() {
        let date = deletion_date();
        let shape: String = date
            .chars()
            .map(|c| if c.is_ascii_digit() { '9' } else { c })
            .collect();
        assert_eq!(shape, "9999-99-99T99:99:99");
    }
}
