//! Saved backups on this computer: finding, renaming, deleting, merging, history and archives.

// A path inside a backup is made from a checked BackupRel, never by joining text: see
// clippy/backup-paths, which CI runs on this module.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]

mod archive;
mod history;
mod history_check;
mod manage;
mod prune;
mod record;
mod survey;

#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use archive::fuzz_zip;
pub use archive::{
    Opened, archive_has_password, archive_password_fits, open_archive, remove_stale_unpacks,
    save_archive,
};
#[cfg(test)]
pub(crate) use history::backup;
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use history::fuzz_run;
pub use history::{
    AsOf, HISTORY, Recorder, Replaced, Run, as_of, changed_records, file_as_of, file_in, gone_from,
    keeps_run, rename_in_runs, runs, versions,
};
pub(crate) use history::{sign_records, try_changed_records};
pub use history_check::{HistoryCheck, verify_history};
pub use manage::{delete_backup, delete_for_good, has_no_trash, merge_backups, rename_backup};
pub use prune::prune;

use crate::backup::tag::tag_of;
use crate::backup::{CHECKSUMS, PHONE_ID, PHONE_TAG, RENAMED, REPORT, load_sums};
use crate::disk::{self, BackupRel, BackupRoot, is_staging};
use crate::password::{LOCK, has_password, lock_of};
use crate::restore::has_personal;
use std::fs;
use std::path::{Path, PathBuf};

/// The phone path a file inside a backup means by itself: `files/…` goes to `/sdcard/…` and
/// `sdcard_<card>/…` to `/storage/<card>/…`. None for any other folder or a path without one.
pub(crate) fn default_phone_path(rel: &str) -> Option<String> {
    let (top, inner) = rel.split_once('/')?;
    match top {
        "files" => Some(format!("/sdcard/{inner}")),
        _ => top
            .strip_prefix("sdcard_")
            .map(|card| format!("/storage/{card}/{inner}")),
    }
}

/// A phone's backup folder, as the Restore tab lists it.
pub struct Saved {
    pub path: PathBuf,
    /// The phone model, from the folder name "<model>_<id>".
    pub name: String,
    /// The latest copy holds files.
    pub files: bool,
    /// Its files are in its older versions only: the latest copy has none.
    pub older_files: bool,
    pub apps: bool,
    /// Which of `PERSONAL` it holds.
    pub personal: [bool; 4],
    /// Days since the last backup into it (its report is rewritten by every backup).
    pub age_days: Option<u64>,
    /// None until a worker has added it up.
    pub bytes: Option<u64>,
    /// It has a password.
    pub password: bool,
    /// Its password was typed in this session and not locked again since.
    pub open: bool,
    /// A change to what its password protects was stopped, so some files do not match it yet.
    pub unfinished: bool,
}

/// The folder itself when it is a backup, else the backups inside it, newest first.
pub fn saved_backups(folder: &Path) -> Vec<Saved> {
    try_saved_backups(folder).unwrap_or_default()
}

/// Like [`saved_backups`], but Err when the folder cannot be read.
pub fn try_saved_backups(folder: &Path) -> std::io::Result<Vec<Saved>> {
    if let Some(one) = try_saved(folder, true)? {
        return Ok(vec![one]);
    }
    let mut found = Vec::new();
    for e in fs::read_dir(folder)? {
        let e = e?;
        if let Some(s) = try_saved(&e.path(), false)? {
            found.push(s);
        }
    }
    found.sort_by_key(|s| s.age_days.unwrap_or(u64::MAX));
    Ok(found)
}

/// True when `path` holds a file only this app writes at the top of a backup, or a run in its
/// history. A folder of the user's own that merely has a `files` or `apps` folder has none, so
/// deleting, renaming and merging leave it alone. Links count for nothing: one could make a
/// folder of the user's own look like a backup.
pub(crate) fn is_ours(path: &Path) -> bool {
    let own = [
        REPORT,
        "errors.log",
        CHECKSUMS,
        RENAMED,
        LOCK,
        PHONE_ID,
        PHONE_TAG,
    ];
    if !disk::is_plain_dir(path) {
        return false;
    }
    own.iter()
        .any(|name| BackupRel::new(name).is_some_and(|name| disk::is_plain_file(&path.at(&name))))
        || has_run(path)
}

/// True when the history of the folder `path` holds a run's record that this app wrote.
fn has_run(path: &Path) -> bool {
    recorded_runs(path).any(|run| history::is_record(&run))
}

/// The folders of the runs with a record in the history of the folder `path`.
fn recorded_runs(path: &Path) -> impl Iterator<Item = PathBuf> {
    let history = path.at(&BackupRel::fixed(HISTORY));
    let runs = disk::is_plain_dir(&history).then(|| fs::read_dir(history));
    let runs = runs.into_iter().flatten().flatten().flatten();
    runs.map(|run| run.path()).filter(|run| {
        disk::is_plain_dir(run) && disk::is_plain_file(&run.at(&BackupRel::fixed(history::RUN)))
    })
}

/// True when a run in the history of the folder `path` kept files of the phone or a card, which
/// an older version still holds when the latest copy has no such folder any more.
fn has_files_in_history(path: &Path) -> bool {
    recorded_runs(path)
        .filter(|run| history::is_record(run))
        .any(|run| {
            fs::read_dir(run).into_iter().flatten().flatten().any(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let ours =
                    name == "files" || name.starts_with("sdcard_") || name.starts_with("storage_");
                ours && disk::is_plain_dir(&e.path())
            })
        })
}

/// True when the folder `dir` or one in it holds a file, or cannot be read: it may hold one. Stops
/// at the first.
fn holds_a_file(dir: &Path) -> bool {
    fs::read_dir(dir).map_or(true, |entries| {
        entries.into_iter().any(|e| {
            let found = e.and_then(|e| Ok((e.file_type()?, e)));
            found.map_or(true, |(kind, e)| {
                // Links and half-written copies are left out of a restore too.
                kind.is_file() && !is_staging(&e.file_name().to_string_lossy())
                    || kind.is_dir() && holds_a_file(&e.path())
            })
        })
    })
}

/// True when `path`, which has a `storage_…` folder, is a backup of a card in File transfer mode
/// alone. The user's own folder may have that name, and even a `report.txt` beside it: a phone's
/// ID, a run's record or a checksum of a file in one of its folders `dirs` says it is a backup.
/// Never through a link, which could lead to another backup's.
fn is_card_backup(path: &Path, dirs: &[String]) -> bool {
    let tag = path.at(&BackupRel::fixed(PHONE_TAG));
    let sums = path.at(&BackupRel::fixed(CHECKSUMS));
    let on_card = |file: &BackupRel| {
        file.as_str()
            .split_once('/')
            .is_some_and(|(top, _)| top.starts_with("storage_") && dirs.iter().any(|d| d == top))
    };
    disk::is_plain_file(&tag) && tag_of(path).is_ok_and(|tag| tag.is_some())
        || has_run(path)
        || disk::is_plain_file(&sums) && load_sums(path).is_ok_and(|sums| sums.keys().any(on_card))
}

pub(crate) fn saved(path: &Path) -> Option<Saved> {
    try_saved(path, false).ok().flatten()
}

/// Like [`saved`], but propagates directory read errors (ignoring unrelated permission-denied
/// subfolders like Windows' System Volume Information when listing a parent drive).
fn try_saved(path: &Path, top: bool) -> std::io::Result<Option<Saved>> {
    // An archive still being unpacked, or one a crash cut short, is not a backup.
    let Some(name) = path.file_name() else {
        return Ok(None);
    };
    if is_staging(&name.to_string_lossy()) {
        return Ok(None);
    }
    // A link to a folder is not a backup: deleting or merging "it" would reach elsewhere.
    if !disk::is_plain_dir(path) {
        return Ok(None);
    }
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if !top && e.kind() == std::io::ErrorKind::PermissionDenied && !is_ours(path) => {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let mut dirs = Vec::new();
    for e in entries {
        let e = e?;
        if e.file_type()?.is_dir() {
            dirs.push(e.file_name().to_string_lossy().into_owned());
        }
    }
    let files = dirs
        .iter()
        .any(|n| n == "files" || n.starts_with("sdcard_"))
        || dirs.iter().any(|n| n.starts_with("storage_")) && is_card_backup(path, &dirs);
    // A backup that moved every file to the history leaves their folders.
    let empty = !dirs
        .iter()
        .filter(|n| *n == "files" || n.starts_with("sdcard_") || n.starts_with("storage_"))
        .filter_map(|n| BackupRel::new(n))
        .any(|top| holds_a_file(&path.at(&top)));
    let older_files = (!files || empty) && has_files_in_history(path);
    let files = files && !older_files;
    let apps = dirs.iter().any(|n| n == "apps");
    // A backup of contacts, messages, calls or calendar alone has only `data`.
    let personal = has_personal(path);
    if !files && !older_files && !apps && !personal.contains(&true) {
        return Ok(None);
    }
    // Backups made before reports existed have errors.log instead.
    let stamp = fs::metadata(path.at(&BackupRel::fixed(REPORT)))
        .or_else(|_| fs::metadata(path.at(&BackupRel::fixed("errors.log"))))
        .or_else(|_| fs::metadata(path))
        .and_then(|m| m.modified())
        .ok();
    let folder = name.to_string_lossy().into_owned();
    Ok(Some(Saved {
        path: path.to_path_buf(),
        name: model_of(
            &folder,
            path.at(&BackupRel::fixed(PHONE_ID)).is_file()
                || path.at(&BackupRel::fixed(PHONE_TAG)).is_file(),
        ),
        files,
        older_files,
        apps,
        personal,
        age_days: stamp
            .and_then(|s| s.elapsed().ok())
            .map(|d| d.as_secs() / 86_400),
        bytes: None,
        password: has_password(path),
        open: crate::password::key(path).is_some(),
        unfinished: lock_of(path).is_ok_and(|l| l.is_some_and(|l| l.pending.is_some())),
    }))
}

/// How big the backup `root` is: everything in its folder but what Export put there, which is a
/// second copy of what the backup holds.
pub fn backup_size(root: &Path) -> u64 {
    let exported = root.at(&BackupRel::fixed(crate::export::EXPORTS));
    let exported = match disk::is_plain_dir(&exported) {
        true => disk::folder_size(&exported),
        false => 0,
    };
    disk::folder_size(root).saturating_sub(exported)
}

/// The name a backup folder goes by where nothing but its path is known: as `saved` names it.
pub fn name_of(folder: &str) -> String {
    model_of(folder, true)
}

/// The phone model in a backup folder's name "<model>_<id>", or "<model>_<id>_<n>" for a second
/// phone with the same model and serial number (only a folder `marked` with its phone's ID).
fn model_of(folder: &str, marked: bool) -> String {
    let numbered = folder.rsplit_once('_').filter(|(_, n)| {
        marked && (1..=2).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())
    });
    let folder = numbered.map_or(folder, |(rest, _)| rest);
    folder
        .rsplit_once('_')
        .map_or(folder, |(model, _)| model)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exported_files_do_not_count_in_a_backups_size() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("files")).unwrap();
        fs::write(dir.path().join("files/a.jpg"), "12345").unwrap();
        fs::create_dir_all(dir.path().join("exports/photos")).unwrap();
        fs::write(dir.path().join("exports/photos/a.jpg"), "12345").unwrap();

        assert_eq!(backup_size(dir.path()), 5);
    }

    #[test]
    fn a_second_phones_folder_shows_the_model_alone() {
        assert_eq!(model_of("Note 9_0123456789ABCDEF_2", true), "Note 9");
        assert_eq!(model_of("Note 9_0123456789ABCDEF", true), "Note 9");
        assert_eq!(model_of("Pixel_12", false), "Pixel");
    }

    #[test]
    fn a_second_phones_folder_marked_by_its_id_alone_shows_the_model_alone() {
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path().join("Note 9_0123456789ABCDEF_2");
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(root.join(PHONE_TAG), "aaaa\nNote 9\n").unwrap();

        assert_eq!(saved(&root).unwrap().name, "Note 9");
    }

    #[test]
    fn a_folder_with_a_checksum_list_is_ours() {
        let dir = tempfile::tempdir().unwrap();
        let (ours, theirs) = (dir.path().join("Pixel 8_A"), dir.path().join("Holiday"));
        for d in [&ours, &theirs] {
            fs::create_dir_all(d.join("files")).unwrap();
        }
        fs::write(ours.join(CHECKSUMS), "").unwrap();

        assert!(is_ours(&ours));
        assert!(!is_ours(&theirs));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_dressed_as_a_backup_is_not_ours() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("Pixel 8_A");
        fs::create_dir_all(real.join("files")).unwrap();
        fs::write(real.join(CHECKSUMS), "").unwrap();

        // A folder that only links to a backup, and a folder whose checksum list is a link.
        let linked = dir.path().join("Linked");
        symlink(&real, &linked).unwrap();
        let faked = dir.path().join("Holiday");
        fs::create_dir_all(faked.join("files")).unwrap();
        symlink(real.join(CHECKSUMS), faked.join(CHECKSUMS)).unwrap();

        assert!(is_ours(&real));
        assert!(!is_ours(&linked));
        assert!(!is_ours(&faked));
        assert!(saved(&linked).is_none());
    }

    /// `storage_…` could be the name of a folder of the user's own, unlike `sdcard_1234-ABCD`.
    #[test]
    fn a_folder_with_only_a_card_is_a_backup_when_something_of_ours_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let sum = "a".repeat(64);
        let files: [(&str, String, bool); 10] = [
            // Sums of the user's own files, none of them in that folder.
            (CHECKSUMS, format!("{sum}  storage_notes.txt\n"), false),
            (CHECKSUMS, format!("{sum}  storage_other/a.jpg\n"), false),
            ("report.txt", "Phone Backup".into(), false),
            ("errors.log", "x".into(), false),
            (CHECKSUMS, format!("{sum}  files/a.jpg\n"), false),
            (PHONE_TAG, "not an ID\nPixel\n".into(), false),
            (CHECKSUMS, format!("{sum}  storage_SD card/a.jpg\n"), true),
            (PHONE_TAG, format!("{}\nPixel\n", "b".repeat(32)), true),
            ("history/r1/run.json", "{}".into(), false),
            ("history/r1/run.json", r#"{"started": 1}"#.into(), true),
        ];
        for (n, (name, text, listed)) in files.into_iter().enumerate() {
            let root = dir.path().join(format!("Pixel_{n}"));
            fs::create_dir_all(root.join("storage_SD card")).unwrap();
            fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            fs::write(root.join(name), text).unwrap();

            let found = saved(&root);

            assert_eq!(found.is_some(), listed, "{n}: {name}");
            assert!(found.is_none_or(|f| f.files && !f.apps), "{n}: {name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_another_backups_marks_makes_no_card_backup() {
        let dir = tempfile::tempdir().unwrap();
        let (real, mine) = (dir.path().join("Pixel_A"), dir.path().join("Mine"));
        for d in [&real, &mine] {
            fs::create_dir_all(d.join("storage_photos")).unwrap();
        }
        fs::write(real.join(PHONE_TAG), format!("{}\nPixel\n", "b".repeat(32))).unwrap();
        let sums = format!("{}  storage_photos/a.jpg\n", "a".repeat(64));
        fs::write(real.join(CHECKSUMS), sums).unwrap();
        fs::write(mine.join(REPORT), "my own").unwrap();
        for name in [PHONE_TAG, CHECKSUMS] {
            std::os::unix::fs::symlink(real.join(name), mine.join(name)).unwrap();
        }

        assert!(saved(&real).is_some() && saved(&mine).is_none());
    }

    #[test]
    fn lists_saved_backups() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("Pixel 8_ABC123").join("files")).unwrap();
        fs::create_dir_all(root.join("SM G991B_R58M").join("apps")).unwrap();
        fs::create_dir_all(root.join("Holiday photos")).unwrap();
        let mut found = saved_backups(root);
        // A backup folder chosen directly is listed alone.
        let one = saved_backups(&root.join("Pixel 8_ABC123"));
        found.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].name.as_str(), found[0].files, found[0].apps),
            ("Pixel 8", true, false)
        );
        assert_eq!(
            (found[1].name.as_str(), found[1].files, found[1].apps),
            ("SM G991B", false, true)
        );
        assert_eq!(found[0].age_days, Some(0));
        assert_eq!(one.len(), 1);
    }

    /// All files were deleted on the phone, or the folder is gone: the older versions hold them.
    #[test]
    fn a_backup_with_files_only_in_its_history_is_listed_without_latest_files() {
        for top in ["files", "sdcard_1234-AB", "storage_SD card"] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("Pixel 8_A");
            let photo = root.join(top).join("DCIM/a.jpg");
            fs::create_dir_all(photo.parent().unwrap()).unwrap();
            fs::write(&photo, "photo").unwrap();
            let rec = Recorder::named(&root, "r1", 1);
            rec.keep_old(&photo).unwrap();
            rec.finish();
            fs::remove_dir_all(root.join(top)).unwrap();

            let found = saved(&root).expect(top);
            assert!(!found.files, "{top}: latest files");
            assert!(found.older_files, "{top}: older files");

            // A backup leaves the folders of the files it moves to the history.
            fs::create_dir_all(root.join(top).join("DCIM/Camera")).unwrap();
            let found = saved(&root).expect(top);
            assert!(!found.files && found.older_files, "{top}: empty folders");
            // Half a copy left by a crash is no file of the backup.
            let staging = root.join(top).join("DCIM/.phone-backup-9-0.part");
            fs::write(&staging, "half").unwrap();
            assert!(saved(&root).expect(top).older_files, "{top}: half a copy");
            fs::write(root.join(top).join("DCIM/Camera/b.jpg"), "photo").unwrap();
            let found = saved(&root).expect(top);
            assert!(found.files && !found.older_files, "{top}: a file again");
            fs::remove_dir_all(root.join(top)).unwrap();

            // Without a record of ours the folder may be the user's own, which could be deleted.
            let record = root.join("history/r1").join(history::RUN);
            for text in ["some text", "{}", "[1]"] {
                fs::write(&record, text).unwrap();
                assert!(saved(&root).is_none(), "{top}: {text}");
            }
            fs::remove_file(&record).unwrap();
            assert!(saved(&root).is_none(), "{top}");
        }
    }

    #[test]
    fn a_history_folder_with_no_record_of_ours_is_not_ours() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_A");
        fs::create_dir_all(root.join("files")).unwrap();
        fs::create_dir_all(root.join("history/r1")).unwrap();
        let record = root.join("history/r1/run.json");
        fs::write(&record, "{}").unwrap();

        assert!(saved(&root).is_some());
        assert!(!is_ours(&root));
        fs::write(&record, r#"{"started": 1}"#).unwrap();
        assert!(is_ours(&root));
    }

    #[test]
    fn a_backup_with_latest_files_does_not_count_them_as_older_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_A");
        let photo = root.join("files/DCIM/a.jpg");
        fs::create_dir_all(photo.parent().unwrap()).unwrap();
        fs::write(&photo, "photo").unwrap();
        let rec = Recorder::named(&root, "r1", 1);
        rec.keep_old(&photo).unwrap();
        rec.finish();

        let found = saved(&root).unwrap();

        assert!(found.files);
        assert!(!found.older_files);
    }

    #[test]
    fn a_backup_of_personal_data_alone_is_listed() {
        let dir = tempfile::tempdir().unwrap();
        let only_data = dir.path().join("Pixel 8_ABC123");
        fs::create_dir_all(only_data.join("data")).unwrap();
        fs::write(only_data.join("data/contacts.txt"), "Row: 0 name=Ann\n").unwrap();
        fs::create_dir_all(dir.path().join("Notes_1/data")).unwrap();

        let found = saved_backups(dir.path());

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Pixel 8");
        assert_eq!(found[0].personal, [true, false, false, false]);
    }

    #[test]
    fn a_half_unpacked_archive_is_never_listed_as_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let half = dir.path().join(".phone-backup-1-open-ab12.part");
        fs::create_dir_all(half.join("files/DCIM")).unwrap();
        assert!(saved_backups(dir.path()).is_empty());
        assert!(saved_backups(&half).is_empty());
    }

    #[test]
    fn try_saved_backups_reports_a_folder_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("gone").join("backups");
        let e = try_saved_backups(&missing).err().unwrap();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
        assert!(saved_backups(&missing).is_empty());
    }

    #[cfg(unix)]
    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn try_saved_backups_reports_an_unreadable_folder() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let e = try_saved_backups(&locked);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(
            e.err().unwrap().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
}
