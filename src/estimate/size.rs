//! What a backup will copy: the picked files on the phone that the last backup does not hold.

use crate::backup::Pick;
use crate::disk::{BackupRel, BackupRoot, walk};
use crate::restore::all_saved_files;
use crate::store::plain_size;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;

/// The files a backup folder holds: for each path inside the phone's storage, the sizes it is
/// held at (the phone's own storage and an SD card can each hold the same path).
pub type Held = HashMap<String, HashSet<u64>>;

/// What the next backup will copy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct New {
    pub bytes: u64,
    pub files: usize,
}

/// The files the backup folder `folder` holds, by their path on the phone. Reads only. A folder
/// that holds no files at all, as one with only apps or personal data, holds none. What cannot
/// be read is an error, as skipping it would make the estimate too high; a sealed file of an
/// odd length is left out, as the next backup copies it again.
pub fn held_files(folder: &Path) -> Result<Held, String> {
    let jobs = match all_saved_files(folder) {
        Ok(jobs) => jobs,
        // all_saved_files also says "no saved files" when an entry could not be read, which may
        // be the files folder itself; only a folder that can be read in full holds nothing.
        Err(e) if crate::restore::no_files_saved(&e) => {
            readable(folder)?;
            return Ok(Held::new());
        }
        Err(e) => return Err(e),
    };
    let mut held = Held::new();
    for job in jobs {
        if let Some(rel) = inside_storage(&job.remote) {
            held.entry(rel.to_string()).or_default().insert(job.size);
        }
    }
    Ok(held)
}

/// The size of the files in the backup folder `folder`'s own `apps` folder, sealed ones by
/// their plain size; 0 when it has none. Links and junctions are left alone, as `held_files`
/// leaves them alone. A file or folder that cannot be read is an error, not skipped: skipping
/// it would make the estimate too high. A sealed file of no valid sealed length counts at its
/// stored length, which is at least what it holds.
pub fn held_apps(folder: &Path) -> Result<u64, String> {
    let apps = folder.at(&BackupRel::fixed("apps"));
    match fs::symlink_metadata(&apps) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return Ok(0),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("Cannot open {}: {e}", apps.display())),
    }
    let found = walk(&apps, |_| false);
    if let Some((path, e)) = found.errors.first() {
        return Err(format!("Cannot open {}: {e}", path.display()));
    }
    let mut total = 0u64;
    for f in found.files {
        let len = plain_size(&f.path, f.len).unwrap_or(f.len);
        total = total.saturating_add(len);
    }
    Ok(total)
}

/// The apps still to copy: the size of all apps on the phone less the size of what the backup's
/// `apps` folder already holds, never below zero. Updated or removed apps make it come out low,
/// never high.
pub fn new_apps(on_phone: u64, held: u64) -> u64 {
    on_phone.saturating_sub(held)
}

/// Err when the folder `folder` or an entry right inside it cannot be read.
fn readable(folder: &Path) -> Result<(), String> {
    let entries =
        fs::read_dir(folder).map_err(|e| format!("Cannot open {}: {e}", folder.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Cannot open {}: {e}", folder.display()))?;
        entry
            .file_type()
            .map_err(|e| format!("Cannot open {}: {e}", folder.display()))?;
    }
    Ok(())
}

/// "/sdcard/DCIM/a.jpg" and "/storage/1A2B-3C4D/DCIM/a.jpg" -> "DCIM/a.jpg", the path inside
/// the storage, as the phone's sizes name it.
fn inside_storage(remote: &str) -> Option<&str> {
    if let Some(rest) = remote.strip_prefix("/sdcard/") {
        return Some(rest);
    }
    remote
        .strip_prefix("/storage/")?
        .split_once('/')
        .map(|(_, rest)| rest)
}

/// The picked files of `phone` (path inside its storage, size) that `held` does not hold at
/// that size: new files, and files that changed since. A file of the same size that changed
/// inside is counted as held, so the estimate can come out a little low, never high.
pub fn new_since(phone: &[(String, u64)], held: &Held, pick: &Pick) -> New {
    let mut new = New::default();
    for (rel, size) in phone {
        if !pick.wants(rel, *size) || held.get(rel).is_some_and(|s| s.contains(size)) {
            continue;
        }
        new.bytes = new.bytes.saturating_add(*size);
        new.files = new.files.saturating_add(1);
    }
    new
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn held(files: &[(&str, u64)]) -> Held {
        let mut held = Held::new();
        for (rel, size) in files {
            held.entry((*rel).to_string()).or_default().insert(*size);
        }
        held
    }

    fn phone(files: &[(&str, u64)]) -> Vec<(String, u64)> {
        files.iter().map(|(r, s)| ((*r).to_string(), *s)).collect()
    }

    #[test]
    fn counts_only_files_the_last_backup_does_not_hold() {
        let on_phone = phone(&[
            ("DCIM/a.jpg", 100),
            ("DCIM/b.jpg", 200),
            ("DCIM/c.jpg", 300),
        ]);
        let backup = held(&[("DCIM/a.jpg", 100), ("DCIM/b.jpg", 200)]);

        let new = new_since(&on_phone, &backup, &Pick::default());

        assert_eq!(
            new,
            New {
                bytes: 300,
                files: 1
            }
        );
    }

    #[test]
    fn a_file_that_changed_size_is_copied_again() {
        let on_phone = phone(&[("Documents/list.txt", 120)]);
        let backup = held(&[("Documents/list.txt", 90)]);

        assert_eq!(new_since(&on_phone, &backup, &Pick::default()).bytes, 120);
    }

    #[test]
    fn files_left_out_of_the_backup_choices_are_not_counted() {
        let on_phone = phone(&[("DCIM/a.jpg", 100), ("Movies/b.mp4", 5_000)]);
        let photos_only = Pick {
            kinds: [true, false, false, false, false],
            ..Pick::default()
        };

        let new = new_since(&on_phone, &Held::new(), &photos_only);

        assert_eq!(
            new,
            New {
                bytes: 100,
                files: 1
            }
        );
    }

    #[test]
    fn phone_paths_on_either_storage_name_the_same_file() {
        assert_eq!(inside_storage("/sdcard/DCIM/a.jpg"), Some("DCIM/a.jpg"));
        assert_eq!(
            inside_storage("/storage/1A2B-3C4D/DCIM/a.jpg"),
            Some("DCIM/a.jpg")
        );
        assert_eq!(inside_storage("/data/local/tmp/x"), None);
    }

    #[test]
    fn apps_already_in_the_backup_are_left_out_and_never_below_zero() {
        assert_eq!(new_apps(100, 0), 100);
        assert_eq!(new_apps(100, 40), 60);
        assert_eq!(new_apps(100, 100), 0);
        assert_eq!(new_apps(100, 150), 0);
    }

    #[test]
    fn held_files_of_a_folder_with_only_apps_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("apps/com.a");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("base.apk"), "1234").unwrap();

        assert_eq!(held_files(dir.path()).unwrap(), Held::new());
    }

    #[test]
    fn held_files_leaves_out_a_sealed_file_of_an_odd_length() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("files")).unwrap();
        fs::write(dir.path().join("files/a.jpg"), "photo").unwrap();
        fs::write(dir.path().join("files/bad.jpg.pbenc"), [0u8]).unwrap();

        assert_eq!(held_files(dir.path()).unwrap(), held(&[("a.jpg", 5)]));
    }

    #[test]
    fn held_files_counts_both_sizes_saved_for_one_phone_path() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("files/DCIM")).unwrap();
        fs::write(dir.path().join("files/DCIM/a_b.jpg"), "one").unwrap();
        fs::write(dir.path().join("files/DCIM/a_b (2).jpg"), "two!").unwrap();
        fs::write(
            dir.path().join(crate::backup::RENAMED),
            "files/DCIM/a_b.jpg\t/sdcard/DCIM/a:b.jpg\nfiles/DCIM/a_b (2).jpg\t/sdcard/DCIM/a:b.jpg\n",
        )
        .unwrap();

        let held = held_files(dir.path()).unwrap();

        assert_eq!(held.get("DCIM/a:b.jpg"), Some(&HashSet::from([3, 4])));
    }

    #[test]
    fn held_apps_sums_the_apps_folder_and_is_zero_when_there_is_none() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("files")).unwrap();
        fs::write(dir.path().join("files/a.jpg"), "photo").unwrap();
        assert_eq!(held_apps(dir.path()).unwrap(), 0);

        let a = dir.path().join("apps/com.a");
        let b = dir.path().join("apps/com.b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("base.apk"), "1234").unwrap();
        fs::write(b.join("split.apk"), "12").unwrap();
        assert_eq!(held_apps(dir.path()).unwrap(), 6);
    }

    #[test]
    fn held_apps_counts_sealed_files_by_their_plain_or_stored_size() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("apps/com.a");
        fs::create_dir_all(&app).unwrap();
        let sealed = crate::password::crypt::sealed_len(100) as usize;
        fs::write(app.join("base.apk.pbenc"), vec![0u8; sealed]).unwrap();
        fs::write(app.join("bad.apk.pbenc"), [0u8; 1]).unwrap();
        assert_eq!(held_apps(dir.path()).unwrap(), 101);
    }

    #[test]
    fn held_apps_leaves_links_and_junctions_alone() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("base.apk"), "12345").unwrap();
        let apps = dir.path().join("apps");
        let app = apps.join("com.real");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("base.apk"), "123").unwrap();
        crate::disk::link_folder(outside.path(), &apps.join("com.linked"));
        assert_eq!(held_apps(dir.path()).unwrap(), 3);

        let linked = dir.path().join("linked");
        fs::create_dir_all(&linked).unwrap();
        crate::disk::link_folder(outside.path(), &linked.join("apps"));
        assert_eq!(held_apps(&linked).unwrap(), 0);
    }

    #[test]
    fn held_apps_errors_on_a_name_that_cannot_be_looked_at() {
        let err = held_apps(Path::new("bad\0name")).unwrap_err();
        assert!(err.starts_with("Cannot open "));
    }

    #[test]
    fn readable_accepts_a_folder_of_plain_entries() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("apps/com.a");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("base.apk"), "1234").unwrap();

        assert_eq!(readable(dir.path()), Ok(()));
    }

    #[test]
    fn readable_errors_on_a_folder_that_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        assert!(readable(&dir.path().join("missing")).is_err());
    }
}
