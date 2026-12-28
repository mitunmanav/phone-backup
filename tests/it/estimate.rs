//! The estimate before a backup: it finds the folder the backup will go to and counts only what
//! that folder does not hold yet.

use crate::common::{FakePhone, back_up, folder};
use phone_backup::backup::{PHONE_ID, Pick, next_folder};
use phone_backup::estimate::{New, held_files, new_since};
use std::fs;

/// The phone's files as its sizes list names them: path inside its storage, size.
fn listed(files: &[(&str, &str)]) -> Vec<(String, u64)> {
    files
        .iter()
        .map(|(rel, body)| ((*rel).to_string(), body.len() as u64))
        .collect()
}

#[test]
fn a_phone_backed_up_before_only_counts_what_is_new() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "first photo");
    phone.put("/sdcard/DCIM/b.jpg", "second photo");
    let root = back_up(&phone, dest.path());
    phone.put("/sdcard/DCIM/c.jpg", "a third, newer photo");

    let found = next_folder(&phone, "Pixel", dest.path()).unwrap();
    let held = held_files(found.as_deref().unwrap()).unwrap();
    let on_phone = listed(&[
        ("DCIM/a.jpg", "first photo"),
        ("DCIM/b.jpg", "second photo"),
        ("DCIM/c.jpg", "a third, newer photo"),
    ]);

    assert_eq!(found.as_deref(), Some(root.as_path()));
    assert_eq!(
        new_since(&on_phone, &held, &Pick::default()),
        New {
            bytes: "a third, newer photo".len() as u64,
            files: 1
        }
    );
}

#[test]
fn a_phone_never_backed_up_here_has_no_folder_yet() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");

    assert_eq!(next_folder(&phone, "Pixel", dest.path()).unwrap(), None);
    assert!(
        std::fs::read_dir(dest.path()).unwrap().next().is_none(),
        "looking wrote nothing"
    );
}

#[test]
fn next_folder_finds_an_old_renamed_backup_by_its_android_id() {
    let dest = folder();
    let phone = FakePhone::new();
    let old = dest.path().join("Holiday photos");
    fs::create_dir_all(old.join("files")).unwrap();
    fs::write(old.join("files/a.txt"), "a").unwrap();
    fs::write(old.join("report.txt"), "report").unwrap();
    fs::write(old.join(PHONE_ID), "a1b2c3d4e5f60001\n").unwrap();

    let found = next_folder(&phone, "Pixel", dest.path()).unwrap();

    assert_eq!(found, Some(old));
}

#[test]
fn next_folder_says_none_yet_for_a_folder_it_must_ask_about() {
    let dest = folder();
    let phone = FakePhone::named("adb-a", "0123456789ABCDEF");
    phone.set_android_id("androidA");
    let old = dest.path().join("Pixel_0123456789ABCDEF");
    fs::create_dir_all(old.join("files")).unwrap();
    fs::write(old.join("files/a.txt"), "a").unwrap();
    fs::write(old.join("report.txt"), "report").unwrap();

    assert_eq!(next_folder(&phone, "Pixel", dest.path()).unwrap(), None);
}
