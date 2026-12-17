//! What a backup will copy: the picked files on the phone that the last backup does not hold.

use crate::backup::Pick;
use crate::restore::saved_files;
use std::collections::{HashMap, HashSet};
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

/// The files the backup folder `folder` holds, by their path on the phone. Reads only.
pub fn held_files(folder: &Path) -> Result<Held, String> {
    let (jobs, _) = saved_files(folder, None)?;
    let mut held = Held::new();
    for job in jobs {
        if let Some(rel) = inside_storage(&job.remote) {
            held.entry(rel.to_string()).or_default().insert(job.size);
        }
    }
    Ok(held)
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
}
