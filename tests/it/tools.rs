//! The Tools page's jobs on a backup and its phone: Free up space deletes from the phone only
//! what the backup holds whole.

use crate::common::{FakePhone, back_up, folder};
use phone_backup::restore::backup_files;
use phone_backup::tools::{OnPhone, chosen_on_phone, delete_from_phone, match_on_phone};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// A backed-up phone with three photos, and every file of its backup, as Free up space is
/// given them.
fn backed_up(dest: &Path) -> (FakePhone, Vec<OnPhone>) {
    let phone = FakePhone::new();
    for name in ["a", "b", "c"] {
        phone.put(&format!("/sdcard/DCIM/{name}.jpg"), format!("photo {name}"));
    }
    let root = back_up(&phone, dest);
    let chosen: HashSet<PathBuf> = backup_files(&root, None)
        .unwrap()
        .into_iter()
        .map(|f| f.0)
        .collect();
    (phone, chosen_on_phone(&root, &chosen).unwrap())
}

#[test]
fn free_up_space_deletes_only_files_whose_checksum_matches() {
    let dest = folder();
    let (phone, wanted) = backed_up(dest.path());
    // Same size, other contents.
    phone.put("/sdcard/DCIM/c.jpg", "photo C");

    let (matched, left) = match_on_phone(&phone, &wanted).unwrap();
    let said = delete_from_phone(&phone, &matched).unwrap();

    assert_eq!((matched.len(), left), (2, 1));
    assert!(said.starts_with("Deleted 2 files from the phone"), "{said}");
    assert_eq!(phone.paths(), ["/sdcard/DCIM/c.jpg"]);
}

#[test]
fn free_up_space_keeps_a_file_changed_on_the_phone_after_the_check() {
    let dest = folder();
    let (phone, wanted) = backed_up(dest.path());
    let (matched, _) = match_on_phone(&phone, &wanted).unwrap();
    phone.put("/sdcard/DCIM/b.jpg", "photo b, edited on the phone");

    let said = delete_from_phone(&phone, &matched).unwrap();

    assert!(said.starts_with("Deleted 2 files from the phone"), "{said}");
    assert!(said.contains("1 file stayed on the phone because it changed there"));
    assert_eq!(
        phone.file("/sdcard/DCIM/b.jpg").as_deref(),
        Some(&b"photo b, edited on the phone"[..])
    );
}

#[test]
fn free_up_space_on_an_unplugged_phone_deletes_nothing() {
    let dest = folder();
    let (phone, wanted) = backed_up(dest.path());
    phone.unplug();

    let e = match_on_phone(&phone, &wanted).unwrap_err();

    assert!(e.starts_with("The phone was disconnected"), "{e}");
    assert_eq!(phone.paths().len(), 3);
}
