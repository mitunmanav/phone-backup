//! Test restores of backups made from a phone: a whole backup passes, a damaged or locked one
//! does not, and the backup is never changed.

use crate::common::{FakePhone, all_but_apps, back_up, folder};
use phone_backup::backup::adb_backup;
use phone_backup::drill::drill;
use phone_backup::password::{Scope, forget, protect, set_password, unlock};
use std::fs;
use std::path::{Path, PathBuf};

fn quiet(_: phone_backup::job::Msg) {}

/// A phone with photos in two folders, a document and two contacts, backed up with
/// everything but apps into `dest`; and the backup folder.
fn backed_up(dest: &Path) -> PathBuf {
    let phone = FakePhone::with_helper();
    phone.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    phone.put("/sdcard/DCIM/Camera/b.jpg", "photo b");
    phone.put("/sdcard/Pictures/Screenshots/c.png", "screenshot");
    phone.put("/sdcard/Documents/notes.txt", "notes");
    phone.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);
    phone.add_contact("Dev Menon", &[("phone_v2", "+91 99000 54321")]);
    let s = adb_backup(&phone, "Pixel", dest, all_but_apps(), &quiet).unwrap();
    assert!(s.errors.is_empty(), "{:?}", s.errors);
    s.root
}

/// Every file in the backup at `root` with its bytes, to show a test restore changed nothing.
fn contents(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut all = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                all.push((path.clone(), fs::read(&path).unwrap()));
            }
        }
    }
    all.sort();
    all
}

#[test]
fn a_whole_backup_passes_and_is_left_as_it_was() {
    let dest = folder();
    let root = backed_up(dest.path());
    let before = contents(&root);

    let said = drill(&root, 1, &quiet).unwrap();

    assert!(said.starts_with("Test restore passed."), "{said}");
    assert!(said.contains("2 contacts"), "{said}");
    assert_eq!(contents(&root), before);
}

#[test]
fn a_file_changed_after_the_backup_fails_and_is_named() {
    let dest = folder();
    let root = backed_up(dest.path());
    let photo = root.join("files/DCIM/Camera/b.jpg");
    let mut bytes = fs::read(&photo).unwrap();
    bytes[0] ^= 1;
    fs::write(&photo, bytes).unwrap();

    let said = drill(&root, 1, &quiet).unwrap_err();

    assert!(said.starts_with("Test restore failed."), "{said}");
    assert!(said.contains("files/DCIM/Camera/b.jpg"), "{said}");
}

#[test]
fn a_missing_file_fails_and_is_named() {
    let dest = folder();
    let root = back_up(&phone_with_two_photos(), dest.path());
    fs::remove_file(root.join("files/DCIM/Camera/a.jpg")).unwrap();

    let said = drill(&root, 1, &quiet).unwrap_err();

    assert!(
        said.contains(
            "1 of the 2 read back are missing from the backup, for example files/DCIM/Camera/a.jpg."
        ),
        "{said}"
    );
}

fn phone_with_two_photos() -> FakePhone {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    phone.put("/sdcard/DCIM/Camera/b.jpg", "photo b");
    phone
}

#[test]
fn a_sealed_backup_needs_its_password_and_then_passes() {
    let dest = folder();
    let root = backed_up(dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    forget(&root);

    let locked = drill(&root, 1, &quiet).unwrap_err();
    assert!(locked.contains("Enter it first"), "{locked}");

    unlock(&root, "pw").unwrap();
    let said = drill(&root, 1, &quiet).unwrap();
    assert!(said.contains("2 contacts"), "{said}");
    forget(&root);
}
