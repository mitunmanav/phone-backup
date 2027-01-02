//! Restoring a backup to a phone, and what a restore finds in a backup on disk before anything
//! goes to a phone: protected backups, unfinished copies and links together.

use crate::common::{
    Asked, FakePhone, ID_FILE, TIME, all_but_apps, back_up, files_only, folder, personal_only, put,
    wait_until_paused, while_paused,
};
use phone_backup::backup::{FolderAnswer, ID_PUT_BACK, Pick, adb_backup, update_sums};
use phone_backup::disk::Staged;
use phone_backup::job::{Cancel, FolderQuestion, JobError, Msg};
use phone_backup::library::{file_as_of, runs};
use phone_backup::password::{Scope, forget, protect, set_password};
use phone_backup::phone::{Device, LINE, stay_awake};
use phone_backup::restore::{
    Part, Row, SPACE_UNKNOWN, airplane_left_on, backup_files, backup_listing, has_personal, marked,
    restore_apps, restore_files, restore_version, take_over, transfer_check,
    transfer_check_answers, transfer_now, transfer_now_answers, transfer_now_taken_over,
};
use phone_backup::store::{is_sealed, plain_path, write_file};
use phone_backup::tools::delete_copies;
use std::fs;

fn quiet(_: phone_backup::job::Msg) {}

fn dated(path: &std::path::Path, secs: u64) {
    // After 1980, so FAT32 and exFAT drives keep the distinct times instead of clamping them.
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + secs))
        .unwrap();
}

fn written(root: &std::path::Path, rel: &str, bytes: &str, secs: u64) -> std::path::PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    dated(&path, secs);
    path
}

/// A phone that was backed up into `dest`, and the backup folder.
fn backed_up(dest: &std::path::Path) -> (FakePhone, std::path::PathBuf) {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    phone.put("/sdcard/DCIM/Camera/b.jpg", "photo b");
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let root = back_up(&phone, dest);
    (phone, root)
}

/// A phone that was backed up into `dest`, and the backup folder: as many photos as one batch of
/// a restore takes, and a document, which goes in the next one.
fn two_batches(dest: &std::path::Path) -> (FakePhone, std::path::PathBuf) {
    let phone = FakePhone::new();
    for i in 0..100 {
        phone.put(
            &format!("/sdcard/DCIM/Camera/{i:03}.jpg"),
            format!("photo {i}"),
        );
    }
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let root = back_up(&phone, dest);
    (phone, root)
}

/// Backs up two files in each of four folders from `old`. Returns the destination and backup
/// folder.
fn eight_file_backup(old: &FakePhone) -> (tempfile::TempDir, std::path::PathBuf) {
    for dir in ["DCIM/Camera", "Documents", "Download", "Music"] {
        for name in ["a", "b"] {
            old.put(
                &format!("/sdcard/{dir}/{name}.bin"),
                format!("{dir} {name}"),
            );
        }
    }
    let dest = folder();
    let root = back_up(old, dest.path());
    (dest, root)
}

#[test]
fn a_restore_pushes_exactly_the_backed_up_files() {
    let dest = folder();
    let (old, root) = backed_up(dest.path());
    let new = FakePhone::new();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.starts_with("Copied 3 files back"), "{said}");
    assert_eq!(new.pushed().len(), 3);
    assert_eq!(new.paths(), old.paths());
    for path in old.paths() {
        assert_eq!(new.file(&path), old.file(&path), "{path}");
    }
}

#[test]
fn a_restore_whose_gallery_scan_fails_says_to_restart_the_phone() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.cut_answers("content call");

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(
        said.contains("Restart the phone so the Gallery shows the restored photos."),
        "{said}"
    );
}

#[test]
fn a_restore_whose_gallery_scan_works_does_not_ask_for_a_restart() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();

    let (said, _) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert!(!said.contains("Restart the phone"), "{said}");
}

#[test]
fn a_restore_of_picked_files_speaks_only_of_them() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    // A name the phone cannot take, which the picker already left out of its list.
    fs::write(
        root.join("renamed.txt"),
        "files/Documents/notes.txt\t/sdcard/Documents/a\\b.txt\n",
    )
    .unwrap();
    let picked: std::collections::HashSet<_> =
        [root.join("files/DCIM/Camera/a.jpg")].into_iter().collect();
    let new = FakePhone::new();

    let (said, failed) = restore_files(&new, &root, Some(&picked), None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.starts_with("Copied 1 file back"), "{said}");
    assert!(!said.contains("not safe"), "{said}");
    let (whole, _) = restore_files(&FakePhone::new(), &root, None, None, false, &quiet).unwrap();
    assert!(whole.contains("not safe to write to"), "{whole}");

    // A transfer asks for what the backup just saved: that file is named and counted.
    let saved = [root.join("files/Documents/notes.txt")]
        .into_iter()
        .chain(picked)
        .collect();
    let new = FakePhone::new();
    let (said, failed) = restore_files(&new, &root, Some(&saved), None, false, &quiet).unwrap();
    assert_eq!(failed, 1, "{said}");
    assert!(
        said.contains("1 file is not put back because their names"),
        "{said}"
    );
    assert_eq!(said.matches("not put back").count(), 1, "{said}");
    assert_eq!(said.matches("a\\b.txt").count(), 1, "{said}");
}

#[test]
fn a_picked_file_wins_over_one_saved_another_way() {
    let dest = folder();
    let root = dest.path();
    put(
        root,
        &[
            ("storage_SD card/DCIM/a.jpg", "picked"),
            ("sdcard_1234-ABCD/DCIM/a.jpg", "other"),
        ],
    );
    let saved = [
        root.join("storage_SD card/DCIM/a.jpg"),
        root.join("sdcard_1234-ABCD/DCIM/a.jpg"),
    ];
    update_sums(root, &[], &saved, &quiet).unwrap();
    let only: std::collections::HashSet<_> = [saved[0].clone()].into_iter().collect();
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/.on-phone", "");

    let (said, failed) = restore_files(&phone, root, Some(&only), None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(
        said.starts_with("Copied 1 file back to the phone. 0 files were already there."),
        "{said}"
    );
    assert_eq!(
        phone.file("/storage/1234-ABCD/DCIM/a.jpg").as_deref(),
        Some(&b"picked"[..])
    );
    assert!(!said.contains("not put back"), "{said}");
}

#[test]
fn a_picked_file_of_a_file_transfer_card_keeps_its_real_name() {
    let dest = folder();
    let root = dest.path();
    put(
        root,
        &[
            ("storage_SD card/CardDocs/_CON.txt", "card console file"),
            ("storage_SD card/CardDocs/other.txt", "other file"),
        ],
    );
    fs::write(
        root.join("card-names.txt"),
        "storage_SD card/CardDocs/_CON.txt\tstorage_SD card/CardDocs/CON.txt\n",
    )
    .unwrap();
    let picked = [root.join("storage_SD card/CardDocs/_CON.txt")];
    update_sums(root, &[], &picked, &quiet).unwrap();
    let only: std::collections::HashSet<_> = picked.into_iter().collect();
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/.on-phone", "");

    let (said, failed) = restore_files(&phone, root, Some(&only), None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.starts_with("Copied 1 file back"), "{said}");
    assert_eq!(
        phone.file("/storage/1234-ABCD/CardDocs/CON.txt").as_deref(),
        Some(&b"card console file"[..]),
        "{said}"
    );
    assert!(phone.file("/storage/1234-ABCD/CardDocs/_CON.txt").is_none());
    assert!(
        phone
            .file("/storage/1234-ABCD/CardDocs/other.txt")
            .is_none()
    );
}

#[test]
fn an_older_version_restores_a_card_folder_only_in_history() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/DCIM/a.jpg", "old card");
    let root = back_up(&phone, dest.path());
    phone.put_at("/storage/1234-ABCD/DCIM/a.jpg", "new card", TIME + 60);
    back_up(&phone, dest.path());
    let first = runs(&root)[0].name.clone();
    fs::remove_dir_all(root.join("sdcard_1234-ABCD")).unwrap();
    let new = FakePhone::new();
    new.put("/storage/1234-ABCD/.on-phone", "");

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        None,
        Some(&first),
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        new.file("/storage/1234-ABCD/DCIM/a.jpg").as_deref(),
        Some(&b"old card"[..]),
        "{said}"
    );
}

#[test]
fn a_picked_file_of_an_older_version_wins_over_one_saved_another_way() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/DCIM/a.jpg", "old card");
    let root = back_up(&phone, dest.path());
    phone.put_at("/storage/1234-ABCD/DCIM/a.jpg", "new card", TIME + 60);
    back_up(&phone, dest.path());
    let first = runs(&root)[0].name.clone();
    put(&root, &[("storage_SD card/DCIM/a.jpg", "old card")]);
    let storage = root.join("storage_SD card/DCIM/a.jpg");
    update_sums(&root, &[], std::slice::from_ref(&storage), &quiet).unwrap();
    let only: std::collections::HashSet<_> = [storage].into_iter().collect();
    let new = FakePhone::new();
    new.put("/storage/1234-ABCD/.on-phone", "");

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        Some(&only),
        Some(&first),
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(
        said.starts_with("Copied 1 file back to the phone. 0 files were already there."),
        "{said}"
    );
    assert_eq!(
        new.file("/storage/1234-ABCD/DCIM/a.jpg").as_deref(),
        Some(&b"old card"[..])
    );
}

#[test]
fn picked_twins_with_the_same_phone_name_keep_their_own_paths() {
    let dest = folder();
    let root = dest.path();
    put(
        root,
        &[
            ("files/DCIM/a.jpg", "winner"),
            ("files/DCIM/b.jpg", "twin b"),
            ("files/DCIM/c.jpg", "twin c"),
        ],
    );
    fs::write(
        root.join("renamed.txt"),
        "files/DCIM/b.jpg\t/sdcard/DCIM/A.jpg\nfiles/DCIM/c.jpg\t/sdcard/DCIM/A.jpg\n",
    )
    .unwrap();
    let every =
        ["files/DCIM/a.jpg", "files/DCIM/b.jpg", "files/DCIM/c.jpg"].map(|rel| root.join(rel));
    for path in &every {
        dated(path, 100);
    }
    update_sums(root, &[], &every, &quiet).unwrap();
    let only = |rels: &[&str]| -> std::collections::HashSet<_> {
        rels.iter().map(|rel| root.join(rel)).collect()
    };

    for (rels, want) in [
        (&["files/DCIM/b.jpg"][..], "twin b"),
        (&["files/DCIM/c.jpg"][..], "twin c"),
    ] {
        let phone = FakePhone::new();
        let (said, failed) =
            restore_files(&phone, root, Some(&only(rels)), None, false, &quiet).unwrap();

        assert_eq!(failed, 0, "{rels:?}: {said}");
        assert!(
            said.starts_with("Copied 1 file back to the phone. 0 files were already there."),
            "{rels:?}: {said}"
        );
        assert_eq!(
            phone.file("/sdcard/DCIM/A.jpg").as_deref(),
            Some(want.as_bytes()),
            "{rels:?}"
        );
    }

    let phone = FakePhone::new();
    let both = only(&["files/DCIM/b.jpg", "files/DCIM/c.jpg"]);
    let (said, failed) = restore_files(&phone, root, Some(&both), None, false, &quiet).unwrap();
    assert_eq!(failed, 0, "{said}");
    assert!(
        said.contains("1 file is not put back because another copy of the same file on the phone goes back instead, for example /sdcard/DCIM/A.jpg."),
        "{said}"
    );
    assert_eq!(
        phone.file("/sdcard/DCIM/A.jpg").as_deref(),
        Some(&b"twin b"[..])
    );

    for (rels, failed_want) in [
        (&["files/DCIM/a.jpg", "files/DCIM/b.jpg"][..], 1),
        (&["files/DCIM/a.jpg", "files/DCIM/c.jpg"][..], 1),
        (
            &["files/DCIM/a.jpg", "files/DCIM/b.jpg", "files/DCIM/c.jpg"][..],
            2,
        ),
    ] {
        let phone = FakePhone::new();
        let (said, failed) =
            restore_files(&phone, root, Some(&only(rels)), None, false, &quiet).unwrap();

        assert_eq!(failed, failed_want, "{rels:?}: {said}");
        assert_eq!(
            phone.file("/sdcard/DCIM/a.jpg").as_deref(),
            Some(&b"winner"[..]),
            "{rels:?}"
        );
        assert_eq!(
            said.matches("apart from capital letters").count(),
            1,
            "{rels:?}: {said}"
        );
        assert!(
            said.contains(&format!(
                "{failed_want} {} not put back because another file in the backup has the same name apart from capital letters",
                if failed_want == 1 { "file is" } else { "files are" }
            )),
            "{rels:?}: {said}"
        );
    }
}

#[test]
fn picked_twins_of_an_older_version_keep_their_own_paths() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "winner");
    phone.put("/sdcard/DCIM/one.jpg", "old one");
    phone.put("/sdcard/DCIM/two.jpg", "old two!");
    let root = back_up(&phone, dest.path());
    phone.put_at("/sdcard/DCIM/one.jpg", "new one", TIME + 60);
    phone.put_at("/sdcard/DCIM/two.jpg", "new two!", TIME + 60);
    back_up(&phone, dest.path());
    let first = runs(&root)[0].name.clone();
    let second = runs(&root)[1].name.clone();
    fs::write(
        root.join("renamed.txt"),
        "files/DCIM/one.jpg\t/sdcard/DCIM/A.jpg\nfiles/DCIM/two.jpg\t/sdcard/DCIM/A.jpg\n",
    )
    .unwrap();
    let old = |rel: &str| root.join("history").join(&second).join(rel);
    let only = |rels: &[&str]| -> std::collections::HashSet<_> {
        rels.iter()
            .map(|rel| root.join("history").join(&second).join(rel))
            .collect()
    };

    for (rels, want) in [
        (&["files/DCIM/one.jpg"][..], "old one"),
        (&["files/DCIM/two.jpg"][..], "old two!"),
    ] {
        let new = FakePhone::new();
        let (said, failed) = restore_version(
            &new,
            "Pixel",
            &root,
            files_only(),
            Some(&only(rels)),
            Some(&first),
            false,
            &quiet,
        )
        .unwrap();

        assert_eq!(failed, 0, "{rels:?}: {said}");
        assert_eq!(
            new.file("/sdcard/DCIM/A.jpg").as_deref(),
            Some(want.as_bytes()),
            "{rels:?}"
        );
    }

    let new = FakePhone::new();
    let both = only(&["files/DCIM/one.jpg", "files/DCIM/two.jpg"]);
    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        Some(&both),
        Some(&first),
        false,
        &quiet,
    )
    .unwrap();
    assert_eq!(failed, 0, "{said}");
    assert!(
        said.contains("1 file is not put back because another copy of the same file on the phone goes back instead, for example /sdcard/DCIM/A.jpg."),
        "{said}"
    );
    assert_eq!(
        new.file("/sdcard/DCIM/A.jpg").as_deref(),
        Some(&b"old one"[..])
    );
    assert!(old("files/DCIM/one.jpg").exists());
}

#[test]
fn a_picked_file_on_a_missing_card_is_counted_for_an_older_version() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put_at("/storage/1234-ABCD/DCIM/a.jpg", "old card", TIME);
    let root = back_up(&phone, dest.path());
    phone.put_at("/storage/1234-ABCD/DCIM/a.jpg", "new card", TIME + 60);
    back_up(&phone, dest.path());
    let first = runs(&root)[0].name.clone();
    let second = runs(&root)[1].name.clone();
    let old = root
        .join("history")
        .join(&second)
        .join("sdcard_1234-ABCD/DCIM/a.jpg");
    let only: std::collections::HashSet<_> = [old].into_iter().collect();
    let new = FakePhone::new();

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        Some(&only),
        Some(&first),
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(new.paths().is_empty(), "{:?}", new.paths());
    assert!(
        said.contains("This phone has no SD card named 1234-ABCD, so the 1 file saved from it cannot be restored."),
        "{said}"
    );
    assert!(
        !said.contains("could not be read in the backup or is no longer there"),
        "{said}"
    );
}

#[test]
fn two_picked_copies_of_one_file_go_back_once_and_that_is_no_failure() {
    let dest = folder();
    let root = dest.path();
    let rels = ["sdcard_1234-ABCD/DCIM/a.jpg", "storage_SD card/DCIM/a.jpg"];
    put(root, &[(rels[0], "photo"), (rels[1], "photo")]);
    let both = rels.map(|rel| root.join(rel));
    update_sums(root, &[], &both, &quiet).unwrap();
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/.on-phone", "");

    let only = both.into_iter().collect();
    let (said, failed) = restore_files(&phone, root, Some(&only), None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.starts_with("Copied 1 file back"), "{said}");
    assert!(!said.contains("not put back"), "{said}");

    // Of everything, as ever, not a word.
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/.on-phone", "");
    let (said, failed) = restore_files(&phone, root, None, None, false, &quiet).unwrap();
    assert_eq!(failed, 0, "{said}");
    assert!(!said.contains("not put back"), "{said}");
}

#[test]
fn a_restore_of_everything_uses_the_later_copy_and_names_the_other() {
    for (sdcard, sdcard_time, storage, storage_time, expected) in [
        ("old card", 100, "new card", 200, "new card"),
        ("new card", 200, "old card", 100, "new card"),
    ] {
        let dest = folder();
        let root = dest.path();
        let sdcard_file = written(root, "sdcard_1234-ABCD/DCIM/a.jpg", sdcard, sdcard_time);
        let storage_file = written(root, "storage_SD card/DCIM/a.jpg", storage, storage_time);
        update_sums(root, &[], &[sdcard_file, storage_file], &quiet).unwrap();
        let phone = FakePhone::new();
        phone.put("/storage/1234-ABCD/.on-phone", "");

        let (said, failed) = restore_files(&phone, root, None, None, false, &quiet).unwrap();

        assert_eq!(failed, 0, "{said}");
        assert_eq!(
            phone.file("/storage/1234-ABCD/DCIM/a.jpg").as_deref(),
            Some(expected.as_bytes()),
            "{said}"
        );
        assert!(
            said.contains("1 file is not put back because another copy of the same file on the phone goes back instead, for example /storage/1234-ABCD/DCIM/a.jpg."),
            "{said}"
        );
    }
}

#[test]
fn a_picked_restore_of_two_copies_uses_the_later_and_names_the_other() {
    let dest = folder();
    let root = dest.path();
    let sdcard_file = written(root, "sdcard_1234-ABCD/DCIM/a.jpg", "old", 100);
    let storage_file = written(root, "storage_SD card/DCIM/a.jpg", "new", 200);
    update_sums(
        root,
        &[],
        &[sdcard_file.clone(), storage_file.clone()],
        &quiet,
    )
    .unwrap();
    let only = [sdcard_file, storage_file].into_iter().collect();
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/.on-phone", "");

    let (said, failed) = restore_files(&phone, root, Some(&only), None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        phone.file("/storage/1234-ABCD/DCIM/a.jpg").as_deref(),
        Some(&b"new"[..])
    );
    assert!(
        said.contains("1 file is not put back because another copy of the same file on the phone goes back instead"),
        "{said}"
    );
}

#[test]
fn copies_with_the_same_file_are_restored_once_without_a_word() {
    let dest = folder();
    let root = dest.path();
    let sdcard_file = written(root, "sdcard_1234-ABCD/DCIM/a.jpg", "photo", 100);
    let storage_file = written(root, "storage_SD card/DCIM/a.jpg", "photo", 200);
    update_sums(
        root,
        &[],
        &[sdcard_file.clone(), storage_file.clone()],
        &quiet,
    )
    .unwrap();
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/.on-phone", "");

    let both: std::collections::HashSet<_> = [sdcard_file, storage_file].into_iter().collect();
    for only in [None, Some(&both)] {
        let phone = FakePhone::new();
        phone.put("/storage/1234-ABCD/.on-phone", "");
        let (said, failed) = restore_files(&phone, root, only, None, false, &quiet).unwrap();
        assert_eq!(failed, 0, "{said}");
        assert!(!said.contains("not put back"), "{said}");
        assert_eq!(
            phone.file("/storage/1234-ABCD/DCIM/a.jpg").as_deref(),
            Some(&b"photo"[..])
        );
    }
}

#[test]
fn among_three_copies_both_differing_from_the_one_going_back_are_named() {
    let dest = folder();
    let root = dest.path();
    let files = [
        written(root, "sdcard_1234-ABCD/DCIM/a.jpg", "photo", 100),
        written(root, "storage_A card/DCIM/a.jpg", "photo", 200),
        written(root, "storage_B card/DCIM/a.jpg", "newer", 300),
    ];
    update_sums(root, &[], &files, &quiet).unwrap();
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/.on-phone", "");

    let (said, failed) = restore_files(&phone, root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        phone.file("/storage/1234-ABCD/DCIM/a.jpg").as_deref(),
        Some(&b"newer"[..]),
        "{said}"
    );
    assert!(
        said.contains("2 files are not put back because another copy of the same file on the phone goes back instead"),
        "{said}"
    );
}

#[test]
fn the_latest_whole_other_copy_goes_back_when_the_chosen_one_may_not_be_whole() {
    let dest = folder();
    let root = dest.path();
    let oldest = written(root, "sdcard_1234-ABCD/DCIM/a.jpg", "oldest", 100);
    let middle = written(root, "storage_A card/DCIM/a.jpg", "middle", 200);
    written(root, "storage_B card/DCIM/a.jpg", "latest", 300);
    update_sums(root, &[], &[oldest, middle], &quiet).unwrap();
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/.on-phone", "");

    let (said, failed) = restore_files(&phone, root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 1, "{said}");
    assert_eq!(
        phone.file("/storage/1234-ABCD/DCIM/a.jpg").as_deref(),
        Some(&b"middle"[..]),
        "{said}"
    );
}

#[test]
fn plain_copies_with_the_same_time_and_no_sums_are_compared_by_contents() {
    let dest = folder();
    let root = dest.path();
    let files = [
        written(root, "sdcard_1234-ABCD/DCIM/a.jpg", "photo", 100),
        written(root, "storage_SD card/DCIM/a.jpg", "phot0", 100),
    ];
    let _ = files;
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/.on-phone", "");

    let (said, failed) = restore_files(&phone, root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(
        said.contains("1 file is not put back because another copy of the same file on the phone goes back instead"),
        "{said}"
    );
}

#[test]
fn a_listing_and_a_restore_of_everything_keep_both_copies_of_one_phone_path() {
    let dest = folder();
    let root = dest.path();
    let older = written(root, "files/DCIM/a_b.jpg", "old", 100);
    let newer = written(root, "files/DCIM/a_b (2).jpg", "newer", 200);
    fs::write(
        root.join("renamed.txt"),
        "files/DCIM/a_b.jpg\t/sdcard/DCIM/a:b.jpg\nfiles/DCIM/a_b (2).jpg\t/sdcard/DCIM/a:b.jpg\n",
    )
    .unwrap();
    update_sums(root, &[], &[older, newer], &quiet).unwrap();

    let listing = backup_listing(root, None).unwrap();

    assert_eq!(listing.files.len(), 2);
    assert_eq!(listing.remotes.len(), 2);
    assert_eq!(
        listing.remotes,
        ["/sdcard/DCIM/a:b.jpg", "/sdcard/DCIM/a:b.jpg"]
    );
    let only: std::collections::HashSet<_> = backup_files(root, None)
        .unwrap()
        .into_iter()
        .map(|(path, ..)| path)
        .collect();
    let phone = FakePhone::new();
    let (said, failed) = restore_files(&phone, root, Some(&only), None, false, &quiet).unwrap();
    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        phone.file("/sdcard/DCIM/a:b.jpg").as_deref(),
        Some(&b"newer"[..]),
        "{said}"
    );
    assert!(
        said.contains("1 file is not put back because another copy of the same file on the phone goes back instead"),
        "{said}"
    );
}

/// Restores a backup's files as of the first version `first` onto a fresh phone, all of them
/// or only `only`.
fn restore_first_version(
    root: &std::path::Path,
    first: &str,
    only: Option<&std::collections::HashSet<std::path::PathBuf>>,
) -> (FakePhone, String, usize) {
    let new = FakePhone::new();
    let (said, failed) = restore_version(
        &new,
        "Pixel",
        root,
        files_only(),
        only,
        Some(first),
        false,
        &quiet,
    )
    .unwrap();
    (new, said, failed)
}

/// `b.jpg` differs from `a.jpg` only in capital letters on the phone, but in the first version
/// `a.jpg` was not there yet: then nothing is in its way, whether it changed since or not.
#[test]
fn a_file_goes_back_in_a_version_from_before_the_one_with_the_same_name_in_capitals() {
    for changed in [false, true] {
        let dest = folder();
        let phone = FakePhone::new();
        phone.put("/sdcard/DCIM/b.jpg", "first");
        let root = back_up(&phone, dest.path());
        phone.put("/sdcard/DCIM/a.jpg", "later");
        if changed {
            phone.put_at("/sdcard/DCIM/b.jpg", "second", TIME + 60);
        }
        back_up(&phone, dest.path());
        let first = runs(&root)[0].name.clone();
        let renamed = "files/DCIM/b.jpg\t/sdcard/DCIM/A.jpg\n";
        fs::write(root.join("renamed.txt"), renamed).unwrap();
        let saved = file_as_of(&root, Some(&first), "files/DCIM/b.jpg")
            .unwrap()
            .unwrap();
        let picked: std::collections::HashSet<_> = [saved].into_iter().collect();

        for only in [None, Some(&picked)] {
            let (new, said, failed) = restore_first_version(&root, &first, only);

            let at = format!("changed {changed}, picked {}", only.is_some());
            assert_eq!(new.paths(), ["/sdcard/DCIM/A.jpg"], "{at}: {said}");
            let bytes = new.file("/sdcard/DCIM/A.jpg");
            assert_eq!(bytes.as_deref(), Some(&b"first"[..]), "{at}");
            assert_eq!(failed, 0, "{at}: {said}");
        }
    }
}

#[test]
fn an_older_version_goes_back_though_the_latest_copy_is_damaged() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "first");
    let root = back_up(&phone, dest.path());
    phone.put_at("/sdcard/DCIM/a.jpg", "second", TIME + 60);
    back_up(&phone, dest.path());
    let first = runs(&root)[0].name.clone();
    // A sealed copy cut off so short that its own size cannot be told.
    let latest = root.join("files/DCIM/a.jpg");
    fs::remove_file(&latest).unwrap();
    fs::write(root.join("files/DCIM/a.jpg.pbenc"), "x").unwrap();
    let old = file_as_of(&root, Some(&first), "files/DCIM/a.jpg");
    let picked: std::collections::HashSet<_> = [old.unwrap().unwrap()].into_iter().collect();

    for only in [None, Some(&picked)] {
        let (new, said, failed) = restore_first_version(&root, &first, only);

        let bytes = new.file("/sdcard/DCIM/a.jpg");
        assert_eq!(bytes.as_deref(), Some(&b"first"[..]), "{said}");
        assert_eq!(failed, 0, "the damaged copy is not asked for: {said}");
    }

    // Its name on the phone is checked beside a damaged copy too.
    let renamed = "files/DCIM/a.jpg\t/sdcard/../../data/a.jpg\n";
    fs::write(root.join("renamed.txt"), renamed).unwrap();
    for only in [None, Some(&picked)] {
        let (new, said, failed) = restore_first_version(&root, &first, only);

        assert!(!new.paths().iter().any(|p| p.contains("a.jpg")), "{said}");
        assert!(said.contains("not safe to write to"), "{said}");
        assert_eq!(failed, 1, "{said}");
    }
}

#[test]
fn a_file_goes_back_from_the_version_that_held_only_its_copy_of_the_other_mode() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/note.txt", "note");
    let root = back_up(&phone, dest.path());
    phone.put_at("/storage/1234-ABCD/a.jpg", "photo", TIME + 60);
    back_up(&phone, dest.path());
    let first = runs(&root)[0].name.clone();
    // Saved in File transfer mode in the first run: the other copy came only with the second.
    put(&root, &[("storage_SD card/a.jpg", "photo")]);
    let copy = root.join("storage_SD card/a.jpg");
    update_sums(&root, &[], &[copy], &quiet).unwrap();
    let new = FakePhone::new();
    new.put("/storage/1234-ABCD/.on-phone", "");

    let version = Some(first.as_str());
    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        None,
        version,
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(failed, 0, "{said}");
    let bytes = new.file("/storage/1234-ABCD/a.jpg");
    assert_eq!(bytes.as_deref(), Some(&b"photo"[..]), "{said}");
}

#[test]
fn a_picked_locked_copy_is_the_one_asked_for_beside_a_plain_one() {
    let dest = folder();
    let root = dest.path();
    put(root, &[("files/a.jpg", "photo")]);
    set_password(root, "pw", Scope::All).unwrap();
    protect(root, &quiet).unwrap();
    let sealed = root.join("files/a.jpg.pbenc");
    fs::write(root.join("files/a.jpg"), "left over").unwrap();
    let only: std::collections::HashSet<_> = [sealed.clone()].into_iter().collect();
    update_sums(root, &[], &[sealed], &quiet).unwrap();
    let phone = FakePhone::new();

    let (said, failed) = restore_files(&phone, root, Some(&only), None, false, &quiet).unwrap();
    forget(root);

    assert_eq!(failed, 0, "{said}");
    let bytes = phone.file("/sdcard/a.jpg");
    assert_eq!(bytes.as_deref(), Some(&b"photo"[..]), "{said}");
}

#[test]
fn a_picked_file_is_named_when_the_whole_folder_of_files_is_gone() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let file = root.join("files/DCIM/Camera/a.jpg");
    let only: std::collections::HashSet<_> = [file].into_iter().collect();
    fs::remove_dir_all(root.join("files")).unwrap();
    let phone = FakePhone::new();

    let (said, failed) = restore_files(&phone, &root, Some(&only), None, false, &quiet).unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(said.contains("/sdcard/DCIM/Camera/a.jpg"), "{said}");
}

/// The copy saved over USB debugging wins, but with no checksum it may not be whole.
#[test]
fn the_other_copy_of_a_file_goes_back_when_the_first_has_no_checksum() {
    let rels = ["sdcard_1234-ABCD/a.jpg", "storage_SD card/a.jpg"];
    for (whole, picked) in [(true, true), (true, false), (false, true)] {
        let at = format!("whole {whole}, picked {picked}");
        let dest = folder();
        let root = dest.path();
        put(
            root,
            &[(rels[0], "cut"), (rels[1], "whole"), ("files/b.txt", "b")],
        );
        let both = rels.map(|rel| root.join(rel));
        for path in &both {
            dated(path, 100);
        }
        let mut summed = vec![root.join("files/b.txt")];
        summed.extend(whole.then(|| both[1].clone()));
        update_sums(root, &[], &summed, &quiet).unwrap();
        let only = picked.then(|| both.into_iter().collect());
        let phone = FakePhone::new();
        phone.put("/storage/1234-ABCD/.on-phone", "");

        let (said, failed) =
            restore_files(&phone, root, only.as_ref(), None, false, &quiet).unwrap();

        let bytes = phone.file("/storage/1234-ABCD/a.jpg");
        assert_eq!(
            bytes.as_deref(),
            whole.then_some(&b"whole"[..]),
            "{at}: {said}"
        );
        assert_eq!(failed, if whole { 1 } else { 2 }, "{at}: {said}");
        assert!(
            said.contains("the backup has no checksum for them"),
            "{at}: {said}"
        );
        assert!(!said.contains("goes back instead"), "{at}: {said}");
    }
}

#[test]
fn the_password_is_asked_for_when_only_the_locked_one_of_two_copies_can_go_back() {
    let dest = folder();
    let root = dest.path();
    put(root, &[("storage_SD card/a.jpg", "whole")]);
    set_password(root, "pw", Scope::All).unwrap();
    protect(root, &quiet).unwrap();
    let sealed = root.join("storage_SD card/a.jpg.pbenc");
    update_sums(root, &[], &[sealed], &quiet).unwrap();
    forget(root);
    // Plain and with no checksum: it may not be whole, so the locked copy has to go.
    put(root, &[("sdcard_1234-ABCD/a.jpg", "cut")]);
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/.on-phone", "");

    for check in [true, false] {
        let asked = std::cell::Cell::new(false);
        let report = |m: Msg| asked.set(asked.get() || matches!(m, Msg::Locked(_)));
        let ended = restore_files(&phone, root, None, None, check, &report);

        assert!(ended.is_err() && asked.get(), "check {check}: {ended:?}");
    }
    assert_eq!(phone.paths(), ["/storage/1234-ABCD/.on-phone"]);
}

#[test]
fn a_damaged_copy_counts_only_in_a_version_that_holds_it() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/a.txt", "a one");
    phone.put("/sdcard/b.txt", "b one");
    let root = back_up(&phone, dest.path());
    for (path, bytes) in [
        ("a.txt", "a two"),
        ("b.txt", "b two"),
        ("later.txt", "later"),
    ] {
        phone.put_at(&format!("/sdcard/{path}"), bytes, TIME + 60);
    }
    back_up(&phone, dest.path());
    let first = runs(&root)[0].name.clone();
    let old = |rel: &str| file_as_of(&root, Some(&first), rel).unwrap().unwrap();
    let (old_a, old_b) = (old("files/a.txt"), old("files/b.txt"));
    for name in ["a.txt", "b.txt", "later.txt"] {
        fs::remove_file(root.join("files").join(name)).unwrap();
        fs::write(root.join("files").join(format!("{name}.pbenc")), "x").unwrap();
    }
    let restore = || {
        let new = FakePhone::new();
        let version = Some(first.as_str());
        let (said, failed) = restore_version(
            &new,
            "Pixel",
            &root,
            files_only(),
            None,
            version,
            false,
            &quiet,
        )
        .unwrap();
        (new, said, failed)
    };

    let (new, said, failed) = restore();
    assert_eq!(
        new.file("/sdcard/a.txt").as_deref(),
        Some(&b"a one"[..]),
        "{said}"
    );
    assert_eq!(
        new.file("/sdcard/b.txt").as_deref(),
        Some(&b"b one"[..]),
        "{said}"
    );
    assert_eq!(failed, 0, "that version had no later.txt: {said}");

    // Both go back under one name, and the first is gone from the history: the other is not.
    let renamed = "files/a.txt\t/sdcard/one.txt\nfiles/b.txt\t/sdcard/one.txt\n";
    fs::write(root.join("renamed.txt"), renamed).unwrap();
    fs::remove_file(&old_a).unwrap();
    assert!(old_b.exists());
    let (new, said, failed) = restore();
    assert_eq!(
        new.file("/sdcard/one.txt").as_deref(),
        Some(&b"b one"[..]),
        "{said}"
    );
    assert_eq!(failed, 1, "the missing older copy, once: {said}");
}

#[test]
fn a_picked_file_that_is_gone_is_named_and_counted() {
    let dest = folder();
    let root = dest.path();
    put(
        root,
        &[
            ("files/DCIM/a.jpg", "photo a"),
            ("files/DCIM/b.jpg", "photo b"),
        ],
    );
    let saved = ["files/DCIM/a.jpg", "files/DCIM/b.jpg"].map(|rel| root.join(rel));
    update_sums(root, &[], &saved, &quiet).unwrap();
    fs::remove_file(&saved[0]).unwrap();
    let only: std::collections::HashSet<_> = [saved[0].clone()].into_iter().collect();
    let phone = FakePhone::new();

    let (said, failed) = restore_files(&phone, root, Some(&only), None, false, &quiet).unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(phone.paths().is_empty(), "{:?}", phone.paths());
    assert!(
        said.contains("1 file is not put back because it could not be read in the backup or is no longer there, for example /sdcard/DCIM/a.jpg."),
        "{said}"
    );
}

#[test]
fn a_picked_file_of_an_older_version_that_was_added_later_is_named_and_counted() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo a");
    let root = back_up(&phone, dest.path());
    let first = runs(&root)[0].name.clone();
    phone.put_at("/sdcard/DCIM/b.jpg", "photo b", TIME + 60);
    back_up(&phone, dest.path());
    let only: std::collections::HashSet<_> = [root.join("files/DCIM/b.jpg")].into_iter().collect();
    let new = FakePhone::new();

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        Some(&only),
        Some(&first),
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(new.paths().is_empty(), "{:?}", new.paths());
    assert!(
        said.contains("1 file is not put back because it could not be read in the backup or is no longer there, for example /sdcard/DCIM/b.jpg."),
        "{said}"
    );
}

#[cfg(unix)]
#[test]
fn a_picked_file_that_is_a_link_now_is_named_and_counted() {
    let dest = folder();
    let root = dest.path();
    let outside = folder();
    put(
        root,
        &[
            ("files/DCIM/a.jpg", "photo a"),
            ("files/DCIM/b.jpg", "photo b"),
        ],
    );
    put(outside.path(), &[("secret.txt", "secret")]);
    let saved = ["files/DCIM/a.jpg", "files/DCIM/b.jpg"].map(|rel| root.join(rel));
    update_sums(root, &[], &saved, &quiet).unwrap();
    fs::remove_file(&saved[0]).unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), &saved[0]).unwrap();
    let only: std::collections::HashSet<_> = [saved[0].clone()].into_iter().collect();
    let phone = FakePhone::new();

    let (said, failed) = restore_files(&phone, root, Some(&only), None, false, &quiet).unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(phone.paths().is_empty(), "{:?}", phone.paths());
    assert!(
        said.contains("1 file is not put back because it could not be read in the backup or is no longer there, for example /sdcard/DCIM/a.jpg."),
        "{said}"
    );
}

#[test]
fn a_picked_sealed_file_with_no_size_is_named_and_counted() {
    let dest = folder();
    let root = dest.path();
    put(
        root,
        &[
            ("files/DCIM/a.jpg", "photo a"),
            ("files/DCIM/b.jpg.pbenc", "x"),
        ],
    );
    let sealed = root.join("files/DCIM/b.jpg.pbenc");
    let only: std::collections::HashSet<_> = [sealed].into_iter().collect();
    let phone = FakePhone::new();

    let (said, failed) = restore_files(&phone, root, Some(&only), None, false, &quiet).unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(phone.paths().is_empty(), "{:?}", phone.paths());
    assert!(
        said.contains("1 file is not put back because it could not be read in the backup or is no longer there, for example /sdcard/DCIM/b.jpg."),
        "{said}"
    );
    assert!(!said.contains("1 file or folder"), "{said}");
}

#[test]
fn a_restore_of_everything_says_and_counts_what_it_did_before() {
    let dest = folder();
    let root = dest.path();
    put(
        root,
        &[
            ("files/DCIM/a.jpg", "photo a"),
            ("files/DCIM/b.jpg", "photo b"),
            ("files/DCIM/c.jpg.pbenc", "x"),
        ],
    );
    fs::write(
        root.join("renamed.txt"),
        "files/DCIM/b.jpg\t/sdcard/DCIM/A.jpg\n",
    )
    .unwrap();
    let phone = FakePhone::new();

    let (said, failed) = restore_files(&phone, root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 2, "{said}");
    assert!(
        said.starts_with("Copied 1 file back to the phone. 0 files were already there."),
        "{said}"
    );
    assert!(
        said.contains("1 file is not put back because another file in the backup has the same name apart from capital letters, and the phone cannot keep both, for example /sdcard/DCIM/A.jpg."),
        "{said}"
    );
    assert!(
        said.contains(
            "1 file or folder in the backup could not be read, so what it holds is not put back."
        ),
        "{said}"
    );
    assert!(
        !said.contains("could not be read in the backup or is no longer there"),
        "{said}"
    );
}

#[test]
fn files_without_a_checksum_are_left_out_of_a_restore() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    // Put in the backup by hand, never checked by a backup.
    put(&root, &[("files/Documents/extra.txt", "not checked")]);
    let new = FakePhone::new();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(new.file("/sdcard/Documents/extra.txt").is_none());
    assert_eq!(new.pushed().len(), 3);
    assert!(
        said.contains("1 file is not put back because the backup has no checksum"),
        "{said}"
    );
}

#[test]
fn restore_leaves_out_a_rotted_copy_and_says_so() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    // Same size, other bytes: the drive damaged the photo after the backup.
    fs::write(root.join("files/DCIM/Camera/a.jpg"), "photo x").unwrap();
    let new = FakePhone::new();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(new.file("/sdcard/DCIM/Camera/a.jpg").is_none());
    assert_eq!(new.pushed().len(), 2);
    assert!(
        said.contains("1 file changed on this computer since the backup and was not put back, for example /sdcard/DCIM/Camera/a.jpg. Run Verify"),
        "{said}"
    );
}

#[test]
fn a_same_size_corrupt_copy_is_removed_and_counted() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.garble_pushes();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 3, "{said}");
    assert!(said.starts_with("Copied 0 files back"), "{said}");
    assert!(said.contains("3 files could not be copied"), "{said}");
    assert!(new.paths().is_empty(), "{:?}", new.paths());
}

#[test]
fn a_phone_without_sha256sum_is_checked_by_size_and_says_so() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.drop_sha256sum();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.starts_with("Copied 3 files back"), "{said}");
    assert!(said.contains("checked by size only"), "{said}");
}

#[test]
fn a_restore_asks_once_whether_the_phone_can_hash_before_any_file_goes() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.drop_sha256sum();

    restore_files(&new, &root, None, None, false, &quiet).unwrap();

    let lines = new.shell_lines();
    let asked: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i] == "sha256sum /dev/null")
        .collect();
    let first_batch = lines.iter().position(|l| l.starts_with("for f in "));
    assert_eq!(asked.len(), 1, "{lines:?}");
    assert!(first_batch.is_some_and(|b| asked[0] < b), "{lines:?}");
}

#[test]
fn a_rotted_copy_goes_back_when_the_check_is_turned_off() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    fs::write(root.join("files/DCIM/Camera/a.jpg"), "photo x").unwrap();
    let new = FakePhone::new();
    let pick = Pick {
        apps: false,
        data: false,
        check_before_restore: false,
        ..Pick::default()
    };

    let (said, failed) =
        restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.file("/sdcard/DCIM/Camera/a.jpg").unwrap(), b"photo x");
}

#[test]
fn a_version_restore_pushes_that_versions_copy() {
    let dest = folder();
    let (phone, root) = backed_up(dest.path());
    phone.put_at("/sdcard/Documents/notes.txt", "notes, edited", TIME + 60);
    back_up(&phone, dest.path());
    let first = runs(&root)[0].name.clone();
    let new = FakePhone::new();

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        None,
        Some(&first),
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        new.file("/sdcard/Documents/notes.txt").as_deref(),
        Some(&b"notes"[..])
    );
}

#[test]
fn a_version_restore_leaves_out_an_older_copy_damaged_in_history() {
    let dest = folder();
    let (phone, root) = backed_up(dest.path());
    phone.put_at("/sdcard/Documents/notes.txt", "notes, edited", TIME + 60);
    back_up(&phone, dest.path());
    let [first, second] = [0, 1].map(|i| runs(&root)[i].name.clone());
    let old = root
        .join("history")
        .join(second)
        .join("files/Documents/notes.txt");
    fs::write(&old, "NOTES").unwrap();
    let new = FakePhone::new();

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        None,
        Some(&first),
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(new.file("/sdcard/Documents/notes.txt").is_none());
    assert!(
        said.contains("changed on this computer since the backup"),
        "{said}"
    );
}

#[test]
fn a_restore_never_replaces_a_file_already_on_the_phone() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.put("/sdcard/Documents/notes.txt", "NOTES");

    let (said, _) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert!(said.contains("1 file was already there"), "{said}");
    assert_eq!(
        new.file("/sdcard/Documents/notes.txt").as_deref(),
        Some(&b"NOTES"[..])
    );
}

#[test]
fn restore_never_replaces_but_names_conflicts() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.put("/sdcard/Documents/notes.txt", "");

    let (check, _) = restore_files(&new, &root, None, None, true, &quiet).unwrap();
    let (said, _) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert!(
        check.contains("0 files already on the phone will be skipped"),
        "{check}"
    );
    assert!(
        check.contains("1 file on the phone has the same name as one in the backup but a different size, so the backup's copy will not be put back, for example /sdcard/Documents/notes.txt."),
        "{check}"
    );
    assert!(said.contains("0 files were already there"), "{said}");
    assert!(
        said.contains("1 file on the phone has the same name as one in the backup but a different size, so the backup's copy was not put back"),
        "{said}"
    );
    assert_eq!(
        new.file("/sdcard/Documents/notes.txt").as_deref(),
        Some(&b""[..])
    );
}

#[test]
fn a_restore_check_changes_nothing_on_the_phone() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();

    let (said, _) = restore_files(&new, &root, None, None, true, &quiet).unwrap();

    assert!(said.starts_with("Files: will copy 3 files"), "{said}");
    assert!(new.pushed().is_empty());
    assert!(new.paths().is_empty());
    let lines = new.shell_lines();
    assert!(
        lines
            .iter()
            .all(|l| !l.starts_with("rm") && !l.starts_with("mkdir")),
        "{lines:?}"
    );
}

#[test]
fn a_restore_check_stops_when_the_phone_could_not_list_its_files() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.unreadable("/sdcard");

    let said = restore_files(&new, &root, None, None, true, &quiet);

    assert_eq!(
        said,
        Err("The phone could not list its files, so nothing was copied. Unlock the phone, then try again.".into())
    );
}

#[test]
fn a_restore_stops_when_the_phone_listing_is_cut_short() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.cut_answers("find ");

    let said = restore_files(&new, &root, None, None, false, &quiet);

    assert!(said.is_err(), "{said:?}");
    assert!(new.pushed().is_empty());
}

#[test]
fn a_restore_installs_only_the_apps_the_phone_lacks() {
    let old = FakePhone::new();
    old.add_app("com.kept", &[("base.apk", "kept")]);
    old.add_app("com.lost", &[("base.apk", "lost"), ("split_en.apk", "en")]);
    let dest = folder();
    let pick = Pick {
        files: false,
        data: false,
        ..Pick::default()
    };
    let root = adb_backup(&old, "Pixel", dest.path(), pick, &quiet)
        .unwrap()
        .root;
    let new = FakePhone::new();
    new.add_app("com.kept", &[("base.apk", "kept")]);

    let (said, failed) = restore_apps(&new, &root, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.starts_with("Installed 1 of 2 apps."), "{said}");
    assert_eq!(new.installed(), [["base.apk", "split_en.apk"]]);
}

#[test]
fn stop_during_the_last_app_install_says_stopped_not_refused() {
    let dest = folder();
    let root = apps_backed_up(dest.path());
    let new = FakePhone::new();
    new.stop_during_install();

    let said = restore_apps(&new, &root, None, false, &quiet).unwrap_err();

    assert_eq!(
        said,
        "You stopped the restore. Apps installed so far stay on the phone."
    );
}

/// A locked installer is opened into a copy just before its install: Stop meanwhile installs
/// nothing more, and the app is not called damaged.
#[test]
fn stop_while_a_locked_installer_is_opened_says_stopped_and_does_not_install_it() {
    let dest = folder();
    let old = FakePhone::new();
    old.add_app("com.first", &[("base.apk", "first")]);
    old.add_app("com.second", &[("base.apk", "second")]);
    let pick = Pick {
        files: false,
        data: false,
        ..Pick::default()
    };
    let root = adb_backup(&old, "Pixel", dest.path(), pick, &quiet)
        .unwrap()
        .root;
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    let new = FakePhone::new();
    let cancel = Cancel::new();
    let _job = cancel.enter();
    let stop_at_the_last = |m: Msg| {
        if matches!(m, Msg::Status(s) if s.starts_with("Installing app 2 of 2")) {
            cancel.stop();
        }
    };

    let said = restore_apps(&new, &root, None, false, &stop_at_the_last);

    forget(&root);
    assert_eq!(
        said.unwrap_err(),
        "You stopped the restore. Apps installed so far stay on the phone."
    );
    assert_eq!(new.installed_bytes(), [[b"first".to_vec()]]);
}

#[test]
fn stop_before_the_saved_apps_are_checked_ends_the_restore_and_its_check() {
    let dest = folder();
    let root = apps_backed_up(dest.path());
    let new = FakePhone::new();
    let cancel = phone_backup::job::Cancel::new();
    let _job = cancel.enter();
    cancel.stop();

    let checked = restore_apps(&new, &root, None, true, &quiet);
    let done = restore_apps(&new, &root, None, false, &quiet);

    let stopped = "You stopped the restore. Apps installed so far stay on the phone.";
    assert_eq!(checked.unwrap_err(), stopped);
    assert_eq!(done.unwrap_err(), stopped);
    assert!(new.installed().is_empty());
}

#[test]
fn checking_the_saved_apps_counts_up_their_installers() {
    let dest = folder();
    let root = apps_backed_up(dest.path());
    let new = FakePhone::new();
    let counted = std::cell::RefCell::new(Vec::new());
    let report = |m: phone_backup::job::Msg| {
        if let phone_backup::job::Msg::Progress { done, total, .. } = m {
            counted.borrow_mut().push((done, total));
        }
    };

    restore_apps(&new, &root, None, true, &report).unwrap();

    assert_eq!(counted.borrow().last(), Some(&(2, 2)));
}

#[test]
fn a_pick_with_no_apps_in_it_says_nothing_about_apps() {
    let dest = folder();
    let root = apps_backed_up(dest.path());
    let picked: std::collections::HashSet<_> =
        [root.join("files/DCIM/a.jpg")].into_iter().collect();
    let new = FakePhone::new();

    let checked = restore_apps(&new, &root, Some(&picked), true, &quiet).unwrap();
    let done = restore_apps(&new, &root, Some(&picked), false, &quiet).unwrap();

    assert_eq!(checked, (String::new(), 0));
    assert_eq!(done, (String::new(), 0));
    assert!(new.shell_lines().is_empty(), "{:?}", new.shell_lines());
}

/// An old phone with one app of two pieces, backed up with its apps only; and the backup.
#[test]
fn an_app_only_in_the_work_profile_is_still_installed() {
    let dest = folder();
    let root = apps_backed_up(dest.path());
    let new = FakePhone::new();
    new.add_work_app("com.lost");

    let (said, failed) = restore_apps(&new, &root, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.installed(), [["base.apk", "split_en.apk"]], "{said}");
}

fn apps_backed_up(dest: &std::path::Path) -> std::path::PathBuf {
    let old = FakePhone::new();
    old.add_app("com.lost", &[("base.apk", "lost"), ("split_en.apk", "en")]);
    let pick = Pick {
        files: false,
        data: false,
        ..Pick::default()
    };
    adb_backup(&old, "Pixel", dest, pick, &quiet).unwrap().root
}

#[test]
fn an_app_missing_a_recorded_piece_is_not_offered_for_install() {
    let dest = folder();
    let root = apps_backed_up(dest.path());
    fs::remove_file(root.join("apps/com.lost/split_en.apk")).unwrap();
    let new = FakePhone::new();

    let (check, _) = restore_apps(&new, &root, None, true, &quiet).unwrap();
    let (said, failed) = restore_apps(&new, &root, None, false, &quiet).unwrap();

    assert!(
        check.starts_with("Apps: none will be installed."),
        "{check}"
    );
    assert!(
        said.contains("Left out 1 app whose backup is missing a piece, so it would not install whole: com.lost."),
        "{said}"
    );
    assert_eq!(failed, 1);
    assert!(new.installed().is_empty());
}

#[test]
fn a_changed_installer_is_left_out_of_an_app_restore() {
    let dest = folder();
    let root = apps_backed_up(dest.path());
    // Same size, other bytes: only its checksum shows the change.
    fs::write(root.join("apps/com.lost/base.apk"), "LOST").unwrap();
    let new = FakePhone::new();

    let (said, failed) = restore_apps(&new, &root, None, false, &quiet).unwrap();

    assert!(
        said.contains(
            "Left out 1 app whose installer is damaged or was not saved whole: com.lost."
        ),
        "{said}"
    );
    assert_eq!(failed, 1);
    assert!(new.installed().is_empty());
}

#[test]
fn a_protected_app_backup_installs_each_app_whole() {
    let dest = folder();
    let root = apps_backed_up(dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    let new = FakePhone::new();

    let (said, failed) = restore_apps(&new, &root, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.installed(), [["base.apk", "split_en.apk"]], "{said}");
    forget(&root);
}

#[test]
fn a_changed_sealed_installer_is_left_out_of_an_app_restore() {
    let dest = folder();
    let root = apps_backed_up(dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    let sealed = root.join("apps/com.lost/split_en.apk.pbenc");
    let mut bytes = fs::read(&sealed).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(&sealed, bytes).unwrap();
    let new = FakePhone::new();

    let (check, _) = restore_apps(&new, &root, None, true, &quiet).unwrap();
    let (said, failed) = restore_apps(&new, &root, None, false, &quiet).unwrap();

    let why = "Left out 1 app whose installer is damaged or was not saved whole: com.lost.";
    assert!(check.contains(why), "{check}");
    assert!(said.contains(why), "{said}");
    assert_eq!(failed, 1);
    assert!(new.installed().is_empty());
    forget(&root);
}

#[test]
fn a_backup_without_its_checksum_list_installs_no_app_and_says_why() {
    let dest = folder();
    let root = apps_backed_up(dest.path());
    fs::remove_file(root.join("checksums.sha256")).unwrap();
    let new = FakePhone::new();

    let (check, _) = restore_apps(&new, &root, None, true, &quiet).unwrap();
    let (said, failed) = restore_apps(&new, &root, None, false, &quiet).unwrap();

    let why = "Left out 1 app because this backup has no checksum list, so nothing shows its installer was saved whole: com.lost.";
    assert!(
        check.starts_with("Apps: none will be installed."),
        "{check}"
    );
    assert!(check.contains(why), "{check}");
    assert!(said.contains(why), "{said}");
    assert_eq!(failed, 1);
    assert!(new.installed().is_empty());
}

#[test]
fn a_cut_app_list_installs_nothing_and_says_why() {
    let old = FakePhone::new();
    old.add_app("com.kept", &[("base.apk", "kept")]);
    let dest = folder();
    let pick = Pick {
        files: false,
        data: false,
        ..Pick::default()
    };
    let root = adb_backup(&old, "Pixel", dest.path(), pick, &quiet)
        .unwrap()
        .root;
    let new = FakePhone::new();
    new.add_app("com.kept", &[("base.apk", "kept")]);
    new.cut_answers("pm list packages");

    let e = restore_apps(&new, &root, None, false, &quiet).unwrap_err();

    assert!(
        e.starts_with("The phone did not say which apps it has"),
        "{e}"
    );
    assert!(new.installed().is_empty());
}

#[test]
fn a_protected_backup_still_shows_its_personal_data() {
    let root = folder();
    let r = root.path();
    set_password(r, "pw", Scope::Data).unwrap();
    fs::create_dir_all(r.join("data")).unwrap();
    let contacts = b"Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/name, display_name=Ann, data1=Ann\n";
    let at = write_file(r, &r.join("data/contacts.txt"), contacts).unwrap();
    write_file(r, &r.join("data/sms.txt"), b"No result found.\n").unwrap();
    assert!(is_sealed(&at));

    // Unlocked, the sealed copies are opened: contacts are there, messages are not.
    assert_eq!(has_personal(r), [true, false, false, false]);
    // Locked, a sealed copy counts: the password opens it.
    forget(r);
    assert_eq!(has_personal(r), [true, false, false, true]);
}

#[test]
fn a_protected_photo_is_offered_once_and_its_unfinished_copy_never() {
    let root = folder();
    let r = root.path();
    set_password(r, "pw", Scope::All).unwrap();
    fs::create_dir_all(r.join("files/DCIM")).unwrap();
    write_file(r, &r.join("files/DCIM/a.jpg"), b"photo").unwrap();
    // A backup stopped while copying the next photo.
    let staged = Staged::new(&r.join("files/DCIM/b.jpg")).unwrap();
    fs::write(staged.path(), "ph").unwrap();

    let files = backup_files(r, None).unwrap();
    let names: Vec<_> = files.iter().map(|f| plain_path(&f.0)).collect();
    assert_eq!(names, [r.join("files/DCIM/a.jpg")]);
    assert!(is_sealed(&files[0].0));
}

#[test]
fn the_picker_list_says_what_it_could_not_read() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    // A sealed copy too short to be one: its size cannot be read.
    put(&root, &[("files/DCIM/Camera/c.jpg.pbenc", "x")]);

    let listing = backup_listing(&root, None).unwrap();

    assert_eq!(listing.files.len(), 3);
    assert_eq!(
        listing.note().unwrap(),
        "1 file or folder in the backup could not be read, so what it holds is left out."
    );
}

#[test]
fn the_picker_list_says_when_an_older_copy_is_missing_from_history() {
    let dest = folder();
    let (phone, root) = backed_up(dest.path());
    phone.put_at("/sdcard/Documents/notes.txt", "notes, edited", TIME + 60);
    back_up(&phone, dest.path());
    let [first, second] = [0, 1].map(|i| runs(&root)[i].name.clone());
    fs::remove_file(
        root.join("history")
            .join(second)
            .join("files/Documents/notes.txt"),
    )
    .unwrap();

    let listing = backup_listing(&root, Some(&first)).unwrap();

    assert_eq!(listing.files.len(), 2);
    assert_eq!(
        listing.note().unwrap(),
        "1 file of that version is left out because the older copy kept in the backup's history is missing, for example /sdcard/Documents/notes.txt."
    );
}

#[test]
fn damaged_name_list_lines_are_said_in_the_listing_a_restore_and_its_check() {
    let dest = folder();
    let root = dest.path();
    put(
        root,
        &[
            ("files/DCIM/a.jpg", "photo a"),
            ("storage_SD card/DCIM/b.txt", "photo b"),
        ],
    );
    let saved = [
        root.join("files/DCIM/a.jpg"),
        root.join("storage_SD card/DCIM/b.txt"),
    ];
    update_sums(root, &[], &saved, &quiet).unwrap();
    fs::write(root.join("renamed.txt"), "not a line\n").unwrap();
    fs::write(root.join("card-names.txt"), "not a line\n").unwrap();
    let both = [
        "1 line of the list of renamed files could not be read",
        "1 line of the list of SD card names could not be read",
    ];
    let twice = |said: &str| both.iter().all(|line| said.matches(line).count() == 1);

    let listing = backup_listing(root, None).unwrap();
    let note = listing.note().unwrap();
    assert!(twice(&note), "{note}");

    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/.on-phone", "");
    let (check, failed) = restore_files(&phone, root, None, None, true, &quiet).unwrap();
    assert_eq!(failed, 0, "{check}");
    assert!(twice(&check), "{check}");

    let (said, failed) = restore_files(&phone, root, None, None, false, &quiet).unwrap();
    assert_eq!(failed, 0, "{said}");
    assert!(twice(&said), "{said}");

    let only: std::collections::HashSet<_> = [root.join("files/DCIM/a.jpg")].into_iter().collect();
    let (picked, failed) = restore_files(&phone, root, Some(&only), None, false, &quiet).unwrap();
    assert_eq!(failed, 0, "{picked}");
    assert!(twice(&picked), "{picked}");
}

#[cfg(unix)]
#[test]
fn nothing_outside_the_backup_is_offered_through_a_link() {
    use phone_backup::restore::saved_apps;

    let root = folder();
    let outside = folder();
    put(
        outside.path(),
        &[("secret.txt", "x"), ("pkg/base.apk", "x")],
    );
    put(
        root.path(),
        &[
            ("files/DCIM/a.jpg", "photo"),
            ("apps/com.real/base.apk", "apk"),
        ],
    );
    let link = |to: &str, at: &str| {
        std::os::unix::fs::symlink(outside.path().join(to), root.path().join(at)).unwrap()
    };
    link("secret.txt", "files/DCIM/secret.txt");
    link("", "files/Elsewhere");
    link("pkg", "apps/com.linked");

    let files = backup_files(root.path(), None).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, root.path().join("files/DCIM/a.jpg"));
    let apps = saved_apps(root.path()).unwrap();
    let packages: Vec<_> = apps.iter().map(|a| a.0.as_str()).collect();
    assert_eq!(packages, ["com.real"]);
}

#[test]
fn a_file_transfer_backup_with_an_sd_card_lists_both_storages_for_restore() {
    let dest = folder();
    let root = dest.path();
    let saved = ["files/DCIM/a.jpg", "storage_SD card/DCIM/b.jpg"];
    put(root, &[(saved[0], "photo a"), (saved[1], "photo b")]);
    let every: Vec<_> = saved.iter().map(|rel| root.join(rel)).collect();
    update_sums(root, &[], &every, &quiet).unwrap();
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/Music/song.mp3", "song");

    let (said, failed) = restore_files(&phone, root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        phone.file("/sdcard/DCIM/a.jpg").as_deref(),
        Some(&b"photo a"[..])
    );
    assert_eq!(
        phone.file("/storage/1234-ABCD/DCIM/b.jpg").as_deref(),
        Some(&b"photo b"[..])
    );
}

#[test]
fn a_restore_to_a_phone_without_the_saved_sd_card_counts_its_files_as_not_put_back() {
    let dest = folder();
    let root = dest.path();
    let saved = ["files/DCIM/a.jpg", "sdcard_9999-ZZ/DCIM/b.jpg"];
    put(root, &[(saved[0], "photo a"), (saved[1], "photo b")]);
    let every: Vec<_> = saved.iter().map(|rel| root.join(rel)).collect();
    update_sums(root, &[], &every, &quiet).unwrap();
    let phone = FakePhone::new();

    let (said, failed) = restore_files(&phone, root, None, None, false, &quiet).unwrap();

    assert!(
        said.contains("This phone has no SD card named 9999-ZZ"),
        "{said}"
    );
    assert_eq!(failed, 1, "{said}");
    assert_eq!(phone.paths(), ["/sdcard/DCIM/a.jpg"]);
}

#[test]
fn a_restore_of_picked_files_counts_only_the_picked_ones_a_missing_sd_card_holds() {
    let dest = folder();
    let root = dest.path();
    let saved = [
        "files/DCIM/a.jpg",
        "sdcard_9999-ZZ/DCIM/b.jpg",
        "sdcard_9999-ZZ/DCIM/c.jpg",
    ];
    put(
        root,
        &[
            (saved[0], "photo a"),
            (saved[1], "photo b"),
            (saved[2], "photo c"),
        ],
    );
    let every: Vec<_> = saved.iter().map(|rel| root.join(rel)).collect();
    update_sums(root, &[], &every, &quiet).unwrap();
    let pick = |rels: &[&str]| -> std::collections::HashSet<_> {
        rels.iter().map(|rel| root.join(rel)).collect()
    };

    let (_, only_a) = restore_files(
        &FakePhone::new(),
        root,
        Some(&pick(&[saved[0]])),
        None,
        false,
        &quiet,
    )
    .unwrap();
    let (said, with_b) = restore_files(
        &FakePhone::new(),
        root,
        Some(&pick(&[saved[0], saved[1]])),
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(only_a, 0);
    assert_eq!(with_b, 1, "{said}");
    assert!(said.contains("the 1 file saved from it"), "{said}");
}

#[test]
fn a_file_made_on_the_phone_during_a_restore_is_left_as_it_was() {
    let dest = folder();
    let (old, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.save_during_push("/sdcard/DCIM/Camera/a.jpg", "taken just now");

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.contains("Copied 2 files back"), "{said}");
    assert!(
        said.contains(
            "1 file on the phone has the same name as one in the backup but a different size"
        ),
        "{said}"
    );
    assert_eq!(
        new.file("/sdcard/DCIM/Camera/a.jpg").as_deref(),
        Some(&b"taken just now"[..])
    );
    assert_eq!(new.paths(), old.paths());
}

#[test]
fn a_broken_copy_is_removed_without_touching_a_file_another_app_made() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.break_pushes();
    new.save_during_push("/sdcard/DCIM/Camera/b.jpg", "taken just now");

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert!(said.contains("3 files could not be copied"), "{said}");
    assert_eq!(failed, 3, "{said}");
    assert_eq!(new.paths(), ["/sdcard/DCIM/Camera/b.jpg"]);
    assert_eq!(
        new.file("/sdcard/DCIM/Camera/b.jpg").as_deref(),
        Some(&b"taken just now"[..])
    );
}

#[test]
fn each_batchs_temp_folder_goes_before_the_next_batch_is_published() {
    let dest = folder();
    let (_, root) = two_batches(dest.path());
    let new = FakePhone::new();
    // Broken copies caught by their size, in the publish line.
    new.break_pushes();
    new.drop_sha256sum();

    let (said, _) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    let lines = new.shell_lines();
    let at = |f: &dyn Fn(&String) -> bool| lines.iter().position(f);
    let first_gone = at(&|l| l.contains("rm -rf ") && l.contains("-0.part"));
    let second_published = at(&|l| l.contains("HAD:") && l.contains("-1.part"));
    assert!(
        first_gone.is_some() && first_gone < second_published,
        "{said}\n{lines:#?}"
    );
    assert!(
        new.paths().iter().all(|p| !p.contains(".part")),
        "{:?}",
        new.paths()
    );
}

#[test]
fn a_broken_copy_that_could_not_be_removed_is_named_not_skipped_next_time() {
    let dest = folder();
    let (old, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.break_pushes();
    new.stick("/sdcard/DCIM");
    let (first, _) = restore_files(&new, &root, None, None, false, &quiet).unwrap();
    new.mend();

    let (second, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert!(
        first.contains("1 temporary folder that a restore made could not be removed from the phone, for example /sdcard/DCIM/Camera/.phone-backup-restore-"),
        "{first}"
    );
    assert_eq!(failed, 0, "{second}");
    assert!(second.starts_with("Copied 3 files back"), "{second}");
    assert_eq!(new.paths(), old.paths());
}

#[test]
fn a_folder_left_on_the_phone_and_not_listed_is_named_for_the_user_to_remove() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    // The list of folders to remove next time cannot be saved.
    fs::create_dir(root.join(".phone-backup-restoring.part")).unwrap();
    let new = FakePhone::new();
    new.break_pushes();
    new.stick("/sdcard/DCIM");

    let (said, _) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert!(
        said.contains("could not be removed from the phone"),
        "{said}"
    );
    assert!(
        !said.contains("The next restore to this phone removes"),
        "{said}"
    );
    assert!(said.contains("Files app"), "{said}");
}

#[test]
fn a_restore_stops_when_the_phone_does_not_say_which_storages_it_has() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.cut_answers("ls /storage");

    let e = restore_files(&new, &root, None, None, false, &quiet).unwrap_err();

    assert!(e.contains("did not say which storages"), "{e}");
    assert!(new.pushed().is_empty());
}

#[test]
fn a_restore_copies_nothing_when_the_phone_does_not_say_its_free_space() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.cut_answers("stat -f");
    new.cut_answers("df -k");

    let (check, _) = restore_files(&new, &root, None, None, true, &quiet).unwrap();
    let e = restore_files(&new, &root, None, None, false, &quiet).unwrap_err();

    assert!(check.contains(SPACE_UNKNOWN), "{check}");
    assert!(
        e.starts_with(SPACE_UNKNOWN) && e.contains("Nothing was copied"),
        "{e}"
    );
    assert!(new.pushed().is_empty());
}

#[test]
fn a_restore_goes_on_without_the_free_space_once_the_user_says_so() {
    let dest = folder();
    let (old, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.cut_answers("stat -f");
    new.cut_answers("df -k");
    let pick = Pick {
        space_unknown_ok: true,
        ..files_only()
    };

    let (said, failed) =
        restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.contains("It went ahead as you chose."), "{said}");
    assert_eq!(new.paths(), old.paths());
}

#[test]
fn a_phone_known_to_be_too_full_gets_nothing_and_is_told_how_much_to_free() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    // Under the 200 MB a restore leaves spare on the phone.
    new.set_free(150_000_000);

    let check = restore_files(&new, &root, None, None, true, &quiet).unwrap_err();
    let e = restore_files(&new, &root, None, None, false, &quiet).unwrap_err();

    for said in [&check, &e] {
        assert!(said.starts_with("Not enough space on the phone"), "{said}");
        assert!(said.contains("Free up space on the phone first."), "{said}");
    }
    assert!(new.pushed().is_empty());
    assert!(new.paths().is_empty(), "{:?}", new.paths());

    // Once space is freed, the same restore goes through.
    new.set_free(1_000_000_000);
    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.paths().len(), 3, "{said}");
}

#[test]
fn names_windows_cannot_hold_come_back_to_the_phone_as_they_were() {
    let dest = folder();
    let old = FakePhone::new();
    let names = [
        // A name that clashes with this app's own sealed copies.
        "/sdcard/Download/key.pbenc",
        // A name Windows keeps for a device.
        "/sdcard/Download/CON.txt",
        // Characters Windows does not allow, in a file and in a folder.
        "/sdcard/Download/what?.txt",
        "/sdcard/Download/a:b/inside.txt",
        // A name ending in a dot, which Windows drops.
        "/sdcard/Download/draft.",
    ];
    for (i, path) in names.iter().enumerate() {
        old.put(path, format!("file {i}"));
    }
    let root = back_up(&old, dest.path());
    assert!(root.join("renamed.txt").is_file());

    let new = FakePhone::new();
    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.paths(), old.paths(), "{said}");
    for path in names {
        assert_eq!(new.file(path), old.file(path), "{path}");
    }
}

#[test]
fn a_phone_without_stat_free_space_is_measured_with_df() {
    let dest = folder();
    let (old, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.cut_answers("stat -f");

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(!said.contains(SPACE_UNKNOWN), "{said}");
    assert_eq!(new.paths(), old.paths());
}

#[test]
fn a_restore_of_long_named_files_sends_only_lines_an_old_phone_accepts() {
    let dest = folder();
    let phone = FakePhone::new();
    let long = "a fairly long folder name for an old phone".repeat(2);
    for i in 0..150 {
        phone.put(&format!("/sdcard/{long}/photo number {i:03}.jpg"), "photo");
    }
    let root = back_up(&phone, dest.path());
    let new = FakePhone::new();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.paths(), phone.paths());
    let longest = new.shell_lines().iter().map(String::len).max().unwrap();
    assert!(longest <= LINE, "{longest}");
}

#[test]
fn files_under_an_unmakeable_folder_are_not_pushed() {
    let dest = folder();
    let old = FakePhone::new();
    old.put("/sdcard/DCIM/a.jpg", "photo");
    old.put("/storage/1234-AB/Music/s.mp3", "song");
    let root = back_up(&old, dest.path());
    let new = FakePhone::new();
    new.put("/storage/1234-AB/other.txt", "already there");
    new.read_only("/storage/1234-AB");

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 1, "{said}");
    assert_eq!(new.pushed().len(), 1, "{:?}", new.pushed());
    assert!(
        said.contains("the phone could not make the folder /storage/1234-AB/Music"),
        "{said}"
    );
}

#[test]
fn a_duplicate_removed_by_tools_can_still_come_back_from_an_old_version() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.put("/sdcard/DCIM/b.jpg", "draft");
    let root = back_up(&phone, dest.path());
    phone.put_at("/sdcard/DCIM/b.jpg", "photo", TIME + 60);
    back_up(&phone, dest.path());
    let (a, b) = (root.join("files/DCIM/a.jpg"), root.join("files/DCIM/b.jpg"));
    delete_copies(&root, &[(b.clone(), 5, a)]).unwrap();
    assert!(!b.exists());
    let first = runs(&root)[0].name.clone();
    let new = FakePhone::new();

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        None,
        Some(&first),
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        new.file("/sdcard/DCIM/b.jpg").as_deref(),
        Some(&b"draft"[..])
    );
}

/// Checks a transfer from `old` to `new` in `dest`, lets `change` alter the checked backup,
/// then transfers to `new` as model `to` with `safety`. The transfer must refuse with the same
/// error and push nothing. Returns the checked backup folder.
fn transfer_rejects_changed_backup(
    old: &FakePhone,
    new: &FakePhone,
    dest: &std::path::Path,
    to: &str,
    safety: bool,
    change: impl FnOnce(&std::path::Path, &std::collections::HashSet<std::path::PathBuf>),
) -> std::path::PathBuf {
    let (made, checked) = transfer_check((old, "Old"), (new, "New"), dest, files_only(), &quiet);
    assert!(checked.is_ok(), "{checked:?}");
    let (root, ran) = made.unwrap();
    change(&root, &ran);
    let r = transfer_now((new, to), dest, &root, &ran, files_only(), safety, &quiet);
    let changed = "The backup changed since the check. Press Check transfer again.";
    if safety {
        assert!(r.as_ref().is_err_and(|e| e.ends_with(changed)), "{r:?}");
    } else {
        assert_eq!(r, Err(changed.into()));
    }
    assert!(new.pushed().is_empty());
    root
}

#[test]
fn sealing_a_checked_backup_makes_the_transfer_ask_for_a_new_check() {
    let dest = folder();
    let old = FakePhone::new();
    old.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    let new = FakePhone::new();
    let root = transfer_rejects_changed_backup(&old, &new, dest.path(), "New", false, |root, _| {
        set_password(root, "pw", Scope::All).unwrap();
        protect(root, &quiet).unwrap();
    });

    forget(&root);
}

#[test]
fn a_file_changed_after_the_check_makes_the_transfer_ask_for_a_new_check() {
    let dest = folder();
    let old = FakePhone::new();
    old.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    let new = FakePhone::new();
    transfer_rejects_changed_backup(&old, &new, dest.path(), "New", false, |_, ran| {
        for file in ran {
            fs::write(file, "edited on this computer since the check").unwrap();
        }
    });
}

const SHARED_SERIAL: &str = "0123456789ABCDEF";

fn answered(question: &FolderQuestion, yes: bool) -> FolderAnswer {
    FolderAnswer {
        phone: question.phone.clone(),
        model: question.model.clone(),
        android_id: question.android_id.clone(),
        phone_id: question.phone_id.clone(),
        folder: question.folder.clone(),
        yes,
    }
}

#[test]
fn a_transfer_check_goes_on_with_the_answer_to_its_folder_question() {
    let dest = folder();
    let old = FakePhone::named("adb-old", SHARED_SERIAL);
    old.set_android_id("");
    old.refuse_id_file();
    old.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    let old_folder = dest.path().join(format!("Old_{SHARED_SERIAL}"));
    put(&old_folder, &[(phone_backup::backup::REPORT, "report")]);
    let new = FakePhone::new();
    let asked = std::cell::RefCell::new(Vec::new());
    let report = |m: Msg| {
        if let Msg::AskFolder(q) = m {
            asked.borrow_mut().push(q);
        }
    };

    let (made, checked) = transfer_check(
        (&old, "Old"),
        (&new, "New"),
        dest.path(),
        files_only(),
        &report,
    );
    assert!(made.is_none(), "{checked:?}");
    let asked = asked.into_inner();
    assert_eq!(asked.len(), 1);
    let answer = [answered(&asked[0], true)];

    let (made, checked) = transfer_check_answers(
        (&old, "Old"),
        (&new, "New"),
        dest.path(),
        files_only(),
        &answer,
        &quiet,
    );

    assert!(checked.is_ok(), "{checked:?}");
    assert_eq!(made.unwrap().0, old_folder);
}

/// An old phone with one photo and a new shared-serial phone that refuses its ID file, with an
/// existing destination folder under the new phone's name: checks the transfer and returns the
/// destination, both phones, the existing folder, the checked backup and its run.
fn shared_serial_safety_check(
    configure: impl FnOnce(&FakePhone),
) -> (
    tempfile::TempDir,
    FakePhone,
    FakePhone,
    std::path::PathBuf,
    std::path::PathBuf,
    std::collections::HashSet<std::path::PathBuf>,
) {
    let dest = folder();
    let old = FakePhone::new();
    old.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    let new = FakePhone::named("adb-new", SHARED_SERIAL);
    new.set_android_id("");
    new.refuse_id_file();
    configure(&new);
    let old_folder = dest.path().join(format!("New_{SHARED_SERIAL}"));
    put(&old_folder, &[(phone_backup::backup::REPORT, "report")]);
    let (made, checked) = transfer_check(
        (&old, "Old"),
        (&new, "New"),
        dest.path(),
        files_only(),
        &quiet,
    );
    assert!(checked.is_ok(), "{checked:?}");
    let (source, ran) = made.unwrap();
    (dest, old, new, old_folder, source, ran)
}

#[test]
fn a_safety_backup_goes_on_with_the_answer_to_its_folder_question() {
    let (dest, _old, new, old_folder, source, ran) = shared_serial_safety_check(|_| {});
    let asked = std::cell::RefCell::new(Vec::new());
    let report = |m: Msg| {
        if let Msg::AskFolder(q) = m {
            asked.borrow_mut().push(q);
        }
    };
    let failed = transfer_now(
        (&new, "New"),
        dest.path(),
        &source,
        &ran,
        files_only(),
        true,
        &report,
    );
    assert!(failed.is_err(), "the safety backup asks first");
    let asked = asked.into_inner();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].folder, old_folder);
    let answer = [answered(&asked[0], true)];

    let (said, failed) = transfer_now_answers(
        (&new, "New"),
        dest.path(),
        (&source, &ran),
        files_only(),
        true,
        &answer,
        &quiet,
    )
    .unwrap_or_else(|e| panic!("the safety backup goes on: {e}"));

    assert!(said.starts_with("Safety backup of New saved in"), "{said}");
    assert_eq!(
        new.file("/sdcard/DCIM/Camera/a.jpg").as_deref(),
        Some(&b"photo a"[..])
    );
    let _ = failed;
}

/// A safety backup that stops to ask whose folder it is must not change airplane mode or
/// stay-awake: a plain backup asks that question before it keeps the phone awake.
#[test]
fn a_safety_backup_asks_whose_folder_it_is_before_changing_the_phone() {
    let marks = folder();
    let awake = folder();
    let (dest, _old, new, _old_folder, source, ran) = shared_serial_safety_check(|new| {
        new.airplane_mode(false);
        new.set_stay_on(Some(0));
    });
    let asked = std::cell::Cell::new(false);
    let airplane_when_asked = std::cell::Cell::new(None);
    let stay_when_asked = std::cell::Cell::new(None);
    let report = |m: Msg| {
        if matches!(m, Msg::AskFolder(_)) {
            asked.set(true);
            airplane_when_asked.set(new.airplane_on());
            stay_when_asked.set(new.stay_on());
        }
    };

    let failed = transfer_now_taken_over(
        (&new, "New"),
        dest.path(),
        (&source, &ran),
        files_only(),
        true,
        &[],
        awake.path(),
        marks.path(),
        &report,
    );

    assert!(failed.is_err(), "the safety backup asks first");
    assert!(asked.get());
    assert_eq!(airplane_when_asked.get(), Some(false));
    assert_eq!(stay_when_asked.get(), Some(0));
    assert_eq!(new.airplane_on(), Some(false));
    assert_eq!(new.stay_on(), Some(0));
}

/// Once the safety backup is done, the restore still takes the phone over.
#[test]
fn a_checked_transfer_turns_airplane_mode_on_while_files_go_back() {
    let dest = folder();
    let marks = folder();
    let awake = folder();
    let old = FakePhone::new();
    old.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    let new = FakePhone::new();
    new.airplane_mode(false);
    new.set_stay_on(Some(0));
    let (made, checked) = transfer_check(
        (&old, "Old"),
        (&new, "New"),
        dest.path(),
        files_only(),
        &quiet,
    );
    assert!(checked.is_ok(), "{checked:?}");
    let (source, ran) = made.unwrap();

    let (said, failed) = transfer_now_taken_over(
        (&new, "New"),
        dest.path(),
        (&source, &ran),
        files_only(),
        true,
        &[],
        awake.path(),
        marks.path(),
        &quiet,
    )
    .unwrap_or_else(|e| panic!("the transfer goes on: {e}"));

    assert!(said.contains("Copied 1 file back to the phone."), "{said}");
    let _ = failed;
    let pushes = new.airplane_during_pushes();
    assert!(
        !pushes.is_empty() && pushes.iter().all(|on| *on),
        "{pushes:?}"
    );
    assert_eq!(new.airplane_on(), Some(false));
    assert_eq!(new.stay_on(), Some(0));
    assert!(!marked(marks.path(), new.serial()));
}

#[test]
fn a_transfer_to_an_unplugged_phone_backs_up_nothing() {
    let dest = folder();
    let old = FakePhone::new();
    old.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    let new = FakePhone::new();
    new.unplug();

    let (made, checked) = transfer_check(
        (&old, "Old"),
        (&new, "New"),
        dest.path(),
        files_only(),
        &quiet,
    );

    assert!(made.is_none(), "{checked:?}");
    assert!(checked.unwrap_err().contains("New"));
    assert_eq!(old.pulls(), 0);
}

/// Pause during the source backup, swap the target, resume: the check must see the other phone.
#[test]
fn another_target_after_a_pause_in_the_source_backup_ends_the_transfer_check() {
    let dest = folder();
    let old = FakePhone::named("adb-from", "FROM0001");
    old.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    let new = FakePhone::named("adb-to", "TO000001");
    let other = FakePhone::named("adb-to", "TO000002");
    other.set_android_id("a1b2c3d4e5f60002");
    let cancel = Cancel::new();
    cancel.pause(true);

    let (made, checked) = while_paused(
        &cancel,
        |_| new.swap_with(&other),
        || {
            transfer_check(
                (&old, "Old"),
                (&new, "New"),
                dest.path(),
                files_only(),
                &quiet,
            )
        },
    );

    let another = JobError::AnotherPhone.to_string();
    let said = checked.as_ref().err().cloned().unwrap_or_default();
    assert!(said.contains(&another), "{checked:?} {made:?}");
}

/// A phone with a contact, two calls, a single and a weekly event, two texts and a picture
/// message, backed up with everything but apps into `dest`; and the backup folder.
fn personal_backed_up(dest: &std::path::Path) -> (FakePhone, std::path::PathBuf) {
    let ms = TIME * 1000;
    let phone = FakePhone::with_helper();
    phone.add_contact(
        "Asha Rao",
        &[
            ("phone_v2", "+91 98450 12345"),
            ("email_v2", "asha@example.com"),
        ],
    );
    phone.add_contact("Dev Menon", &[("phone_v2", "+91 99000 54321")]);
    phone.add_call("+919845012345", ms, 42, 1);
    phone.add_call("+919900054321", ms + 60_000, 0, 3);
    phone.add_event("Dentist", ms, ms + 3_600_000, "");
    phone.add_event("Team call", ms, ms + 1_800_000, "FREQ=WEEKLY");
    phone.add_text("+919845012345", ms, 1, "Running late, start without me");
    phone.add_text("+919845012345", ms + 5_000, 2, "No problem");
    phone.add_picture_message(
        "+919900054321",
        TIME,
        "The view",
        "IMG_0001.jpg",
        b"jpeg bytes",
    );
    let s = adb_backup(&phone, "Pixel", dest, all_but_apps(), &quiet).unwrap();
    assert!(s.errors.is_empty(), "{:?}", s.errors);
    (phone, s.root)
}

#[test]
fn contacts_calls_and_calendar_come_back_after_a_restore() {
    let dest = folder();
    let (old, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    let pick = Pick {
        personal: [true, true, true, false],
        ..personal_only()
    };

    let (said, failed) =
        restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.contains("Contacts: added 2 of 2."), "{said}");
    assert!(said.contains("Call history: added 2 of 2."), "{said}");
    assert!(said.contains("Calendar: added 2 of 2."), "{said}");
    assert_eq!(new.contacts(), old.contacts());
    assert_eq!(new.calls(), old.calls());
    assert_eq!(new.events(), old.events());
    assert!(new.texts().is_empty());
}

#[test]
fn contact_photos_and_groups_come_back() {
    let dest = folder();
    let old = FakePhone::with_helper();
    old.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);
    old.give_photo("Asha Rao", "/9j/4AAQSkZJRg==");
    old.put_in_group("Asha Rao", "Book club");
    old.put_in_group("Asha Rao", "Family");
    old.add_contact("Dev Menon", &[("phone_v2", "+91 99000 54321")]);
    old.put_in_group("Dev Menon", "Book club");
    let backup = adb_backup(&old, "Pixel", dest.path(), all_but_apps(), &quiet).unwrap();
    assert!(backup.errors.is_empty(), "{:?}", backup.errors);
    let new = FakePhone::with_helper();
    let pick = Pick {
        personal: [true, false, false, false],
        ..personal_only()
    };

    let (said, failed) =
        restore_version(&new, "Pixel", &backup.root, pick, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.contains("Contacts: added 2 of 2."), "{said}");
    assert_eq!(new.contacts(), old.contacts());
    assert_eq!(new.photos(), ["Asha Rao: /9j/4AAQSkZJRg=="]);
    assert_eq!(
        new.groups(),
        [
            "Asha Rao: Book club",
            "Asha Rao: Family",
            "Dev Menon: Book club"
        ]
    );
}

#[test]
fn event_reminders_come_back() {
    let dest = folder();
    let ms = TIME * 1000;
    let old = FakePhone::with_helper();
    old.add_event("Dentist", ms, ms + 3_600_000, "");
    old.remind("Dentist", 30);
    old.remind("Dentist", 1440);
    old.add_event("Team call", ms, ms + 1_800_000, "FREQ=WEEKLY");
    let backup = adb_backup(&old, "Pixel", dest.path(), all_but_apps(), &quiet).unwrap();
    assert!(backup.errors.is_empty(), "{:?}", backup.errors);
    let new = FakePhone::with_helper();
    let pick = Pick {
        personal: [false, false, true, false],
        ..personal_only()
    };

    let (said, failed) =
        restore_version(&new, "Pixel", &backup.root, pick, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.contains("Calendar: added 2 of 2."), "{said}");
    assert_eq!(new.events(), old.events());
    assert_eq!(new.reminders(), ["Dentist: 30, 1440"]);
}

#[test]
fn a_photo_or_group_already_on_the_phone_is_not_added_twice() {
    let dest = folder();
    let old = FakePhone::with_helper();
    old.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);
    old.give_photo("Asha Rao", "/9j/4AAQSkZJRg==");
    old.put_in_group("Asha Rao", "Book club");
    let backup = adb_backup(&old, "Pixel", dest.path(), all_but_apps(), &quiet).unwrap();
    let new = FakePhone::with_helper();
    let contacts_only = Pick {
        personal: [true, false, false, false],
        ..personal_only()
    };
    restore_version(
        &new,
        "Pixel",
        &backup.root,
        contacts_only.clone(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    let (said, _) = restore_version(
        &new,
        "Pixel",
        &backup.root,
        contacts_only,
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert!(said.contains("Contacts: added 0 of 1."), "{said}");
    assert_eq!(new.photos().len(), 1);
    assert_eq!(new.groups().len(), 1);
}

/// The `files` folder can be picked in place of the backup; contacts still come back.
#[test]
fn a_restore_from_the_files_folder_brings_contacts_back_too() {
    let dest = folder();
    let (old, root) = personal_backed_up(dest.path());
    std::fs::create_dir_all(root.join("files")).unwrap();
    let new = FakePhone::with_helper();
    let pick = Pick {
        personal: [true, false, false, false],
        ..personal_only()
    };

    let (said, _) = restore_version(
        &new,
        "Pixel",
        &root.join("files"),
        pick,
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert!(said.contains("Contacts: added 2 of 2."), "{said}");
    assert_eq!(new.contacts(), old.contacts());
    assert!(root.join("restore-report.txt").is_file());
    assert!(!root.join("files/restore-report.txt").exists());
}

#[test]
fn a_first_batch_without_an_answer_leaves_the_count_unconfirmed() {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    new.hang_up_after_insert();
    let pick = Pick {
        personal: [true, false, false, false],
        ..personal_only()
    };

    let said = restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap_err();

    assert!(said.contains("Contacts: added 0 of 2."), "{said}");
    assert!(said.contains("this count is not confirmed"), "{said}");
}

#[test]
fn a_picture_whose_copy_never_reached_the_phone_is_named_as_the_reason() {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    // The helper's inbox cannot be written, as on a phone whose storage is full.
    new.read_only("/sdcard/Android/data/org.phonebackup.companion");
    let pick = messages_only();

    let (said, failed) =
        restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(said.contains("Picture messages: added 0 of 1."), "{said}");
    assert!(
        said.contains("1 picture message attachment could not be copied to the phone"),
        "{said}"
    );
}

#[test]
fn a_picture_cut_short_on_its_way_keeps_its_message_off_the_phone() {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    // Half of each file arrives, as when the cable is pulled during a push.
    new.break_pushes();
    let pick = messages_only();

    let (said, failed) =
        restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(said.contains("Picture messages: added 0 of 1."), "{said}");
    assert!(new.picture_messages().is_empty(), "{said}");
    assert!(
        said.contains("1 picture message attachment could not be copied to the phone"),
        "{said}"
    );
}

#[test]
fn a_picture_cut_short_that_the_phone_will_not_remove_keeps_its_message_off_the_phone() {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    new.break_pushes();
    new.stick("/sdcard/Android/data/org.phonebackup.companion/files/in");
    let pick = messages_only();

    let (said, failed) =
        restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(said.contains("Picture messages: added 0 of 1."), "{said}");
    assert!(new.picture_messages().is_empty(), "{said}");
}

#[test]
fn a_damaged_full_copy_of_contacts_is_named_when_the_plain_one_is_used() {
    let dest = folder();
    let (old, root) = personal_backed_up(dest.path());
    assert!(root.join("data/contacts.json").is_file());
    fs::write(root.join("data/contacts.json"), "damaged").unwrap();
    let new = FakePhone::with_helper();
    let pick = Pick {
        personal: [true, false, false, false],
        ..personal_only()
    };

    let (said, _) = restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap();

    assert!(said.contains("Contacts: added 2 of 2."), "{said}");
    assert!(
        said.contains("Contacts: the backup's full copy could not be used"),
        "{said}"
    );
    assert_eq!(new.contacts().len(), old.contacts().len());
}

#[test]
fn a_second_personal_restore_adds_nothing() {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    restore_version(
        &new,
        "Pixel",
        &root,
        personal_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();
    let before = (new.contacts(), new.calls(), new.events(), new.texts());

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        personal_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(said.matches("added 0 of").count(), 5, "{said}");
    assert_eq!(
        (new.contacts(), new.calls(), new.events(), new.texts()),
        before
    );
    assert_eq!(new.picture_messages().len(), 1);
}

/// The messages part of a backup.
fn messages_only() -> Pick {
    Pick {
        personal: [false, false, false, true],
        ..personal_only()
    }
}

/// A wait the made-up user leaves to run out would take three minutes on a real clock.
const NO_REAL_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

#[test]
fn messages_come_back_and_the_user_picks_their_messages_app_again() {
    let dest = folder();
    let (old, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    new.messages_app("Messages");
    new.user_switches_back();

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        messages_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.contains("Messages: added 2 of 2."), "{said}");
    assert!(!said.contains("still the messages app"), "{said}");
    assert_eq!(new.texts(), old.texts());
    assert_eq!(new.role_screens(), ["ask", "default apps"]);
    assert_eq!(new.messages_app_now(), "Messages");
}

#[test]
fn a_busy_helper_still_sees_the_user_pick_their_messages_app_again() {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    new.messages_app("Messages");
    new.user_switches_back();
    new.helper_busy_after_adding();

    let (said, _) = restore_version(
        &new,
        "Pixel",
        &root,
        messages_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert!(!said.contains("still the messages app"), "{said}");
    assert_eq!(new.role_screens(), ["ask", "default apps"]);
    assert_eq!(new.messages_app_now(), "Messages");
}

#[test]
fn a_user_who_never_switches_back_is_told_the_helper_stays() {
    let dest = folder();
    let (old, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    new.messages_app("Messages");
    let began = std::time::Instant::now();

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        messages_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert!(began.elapsed() < NO_REAL_WAIT, "{:?}", began.elapsed());
    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.texts(), old.texts());
    assert!(
        said.contains("Phone Backup Helper is still the messages app on Pixel, so it stays there. In Settings, under Default apps, choose Messages again"),
        "{said}"
    );
    assert_eq!(new.role_screens(), ["ask", "default apps"]);
    assert_eq!(new.messages_app_now(), "Phone Backup Helper");
}

#[test]
fn a_user_who_refuses_the_helper_gets_no_messages_and_keeps_their_app() {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    new.messages_app("Messages");
    new.user_when_asked(Asked::Refuses);

    let err = restore_version(
        &new,
        "Pixel",
        &root,
        messages_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap_err();

    assert!(
        err.contains("Phone Backup Helper was not chosen as the messages app"),
        "{err}"
    );
    assert!(new.texts().is_empty());
    assert!(new.picture_messages().is_empty());
    // Nothing to hand back: the user's app never left.
    assert_eq!(new.role_screens(), ["ask"]);
    assert_eq!(new.messages_app_now(), "Messages");
}

#[test]
fn a_user_who_never_answers_the_helper_gets_no_messages_after_the_wait() {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    new.messages_app("Messages");
    new.user_when_asked(Asked::Ignores);
    let began = std::time::Instant::now();

    let err = restore_version(
        &new,
        "Pixel",
        &root,
        messages_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap_err();

    assert!(began.elapsed() < NO_REAL_WAIT, "{:?}", began.elapsed());
    assert!(
        err.contains("the phone did not make Phone Backup Helper its messages app"),
        "{err}"
    );
    assert!(new.texts().is_empty());
    assert_eq!(new.role_screens(), ["ask"]);
    assert_eq!(new.messages_app_now(), "Messages");
}

#[test]
fn a_helper_rejected_by_android_still_asks_the_user_to_switch_back() {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    new.messages_app("Messages");
    new.user_switches_back();
    new.helper_rejects_sms_role();

    let err = restore_version(
        &new,
        "Pixel",
        &root,
        messages_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap_err();

    assert!(
        err.contains("did not make Phone Backup Helper its messages app"),
        "{err}"
    );
    assert_eq!(new.role_screens(), ["ask", "default apps"]);
    assert_eq!(new.messages_app_now(), "Messages");
}

/// A phone whose messages app is "Messages", with a user who picks it again at the end.
fn phone_that_switches_back() -> FakePhone {
    let new = FakePhone::with_helper();
    new.messages_app("Messages");
    new.user_switches_back();
    new
}

/// Restores the messages of a backup to `new`, doing `midway` to it once the restore starts
/// adding them.
fn restore_messages_cut_short(
    new: &FakePhone,
    midway: impl Fn(&FakePhone),
) -> Result<(String, usize), String> {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let cut = std::cell::Cell::new(false);
    let report = |m: phone_backup::job::Msg| {
        if let phone_backup::job::Msg::Status(s) = m
            && s == "Adding messages…"
            && !cut.replace(true)
        {
            midway(new);
        }
    };
    let said = restore_version(
        new,
        "Pixel",
        &root,
        messages_only(),
        None,
        None,
        false,
        &report,
    );
    assert!(cut.get(), "the restore never began adding messages");
    said
}

#[test]
fn stop_while_adding_messages_still_gives_the_messages_app_back() {
    let new = phone_that_switches_back();
    let cancel = phone_backup::job::Cancel::new();
    let _job = cancel.enter();

    let said = restore_messages_cut_short(&new, |_| cancel.stop());

    assert!(said.is_err(), "{said:?}");
    assert_eq!(new.role_screens(), ["ask", "default apps"]);
    assert_eq!(new.messages_app_now(), "Messages");
}

#[test]
fn an_unplug_while_adding_messages_still_tries_to_give_the_messages_app_back() {
    let new = phone_that_switches_back();

    let said = restore_messages_cut_short(&new, |new| {
        new.unplug();
        new.hang_up_after_insert();
    });

    assert!(said.is_err(), "{said:?}");
    assert_eq!(new.role_screens(), ["ask", "default apps"]);
}

#[test]
fn a_panic_while_adding_messages_still_gives_the_messages_app_back() {
    let new = phone_that_switches_back();

    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        restore_messages_cut_short(&new, |_| panic!("a restore that went wrong"))
    }));

    assert!(crashed.is_err());
    assert_eq!(new.role_screens(), ["ask", "default apps"]);
    assert_eq!(new.messages_app_now(), "Messages");
}

#[test]
fn messages_and_picture_messages_come_back_once() {
    let dest = folder();
    let (old, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    let pick = messages_only();

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        pick.clone(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();
    restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.contains("Messages: added 2 of 2."), "{said}");
    assert!(said.contains("Picture messages: added 1 of 1."), "{said}");
    assert_eq!(new.texts(), old.texts());
    assert_eq!(new.picture_messages(), old.picture_messages());
    assert!(
        !new.paths()
            .iter()
            .any(|p| p.contains("companion/files/in/")),
        "{:?}",
        new.paths()
    );
}

#[test]
fn a_second_restore_does_not_add_a_picture_message_twice_when_another_lost_a_picture() {
    let dest = folder();
    let old = FakePhone::with_helper();
    old.add_picture_message_pictures(
        "+919900054321",
        TIME,
        "The view",
        &[("a.jpg", b"jpeg a"), ("b.jpg", b"jpeg b")],
    );
    old.add_picture_message_pictures(
        "+919900054321",
        TIME,
        "The view",
        &[("a.jpg", b"jpeg a"), ("b.jpg", b"jpeg b")],
    );
    let s = adb_backup(&old, "Pixel", dest.path(), personal_only(), &quiet).unwrap();
    assert!(s.errors.is_empty(), "{:?}", s.errors);
    let root = s.root;
    // The first message's b.jpg was not saved; its a.jpg was.
    let parts = fs::read_to_string(root.join("data/mms/parts.txt")).unwrap();
    let unsaved = parts
        .lines()
        .find_map(|line| {
            let cols: Vec<&str> = line.split('\t').collect();
            (cols.get(1) == Some(&"1") && cols.get(4).is_some_and(|name| name.ends_with("_b.jpg")))
                .then(|| cols[4].to_string())
        })
        .expect("parts.txt lists the first message's b.jpg");
    fs::remove_file(root.join("data/mms").join(unsaved)).unwrap();
    let new = FakePhone::with_helper();
    let pick = messages_only();

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        pick.clone(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.contains("Picture messages: added 2 of 2."), "{said}");
    assert_eq!(new.picture_messages().len(), 2, "{said}");
    let (said, failed) =
        restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.contains("Picture messages: added 0 of 2."), "{said}");
    assert_eq!(new.picture_messages().len(), 2, "{said}");
}

/// A photo taken in July 2017, long before `TIME`.
const TAKEN: i64 = 1_500_000_000;

#[test]
fn a_restored_file_keeps_its_date_on_the_phone() {
    let dest = folder();
    let old = FakePhone::new();
    old.put_at("/sdcard/DCIM/Camera/old.jpg", "old photo", TAKEN);
    old.put("/sdcard/DCIM/Camera/new.jpg", "new photo");
    let root = back_up(&old, dest.path());
    let new = FakePhone::new();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.time("/sdcard/DCIM/Camera/old.jpg"), Some(TAKEN));
    assert_eq!(new.time("/sdcard/DCIM/Camera/new.jpg"), Some(TIME));
}

#[test]
fn a_restored_file_from_a_protected_backup_keeps_its_date_on_the_phone() {
    let dest = folder();
    let old = FakePhone::new();
    old.put_at("/sdcard/DCIM/Camera/old.jpg", "old photo", TAKEN);
    let root = back_up(&old, dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    let new = FakePhone::new();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    forget(&root);
    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.time("/sdcard/DCIM/Camera/old.jpg"), Some(TAKEN));
}

#[test]
fn a_protected_backups_copy_that_the_phone_got_wrong_is_removed_and_counted() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    let new = FakePhone::new();
    new.garble_pushes();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    forget(&root);
    assert_eq!(failed, 3, "{said}");
    assert!(said.contains("3 files could not be copied"), "{said}");
    assert!(new.paths().is_empty(), "{:?}", new.paths());
}

#[test]
fn a_protected_backup_restores_each_file_as_it_was() {
    let dest = folder();
    let old = FakePhone::new();
    old.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    old.put("/sdcard/DCIM/Camera/b.jpg", vec![7u8; 300_000]);
    old.put("/sdcard/Documents/notes.txt", "notes");
    old.put("/sdcard/Documents/empty.txt", "");
    let root = back_up(&old, dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    let new = FakePhone::new();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    forget(&root);
    assert_eq!(failed, 0, "{said}");
    assert!(said.starts_with("Copied 4 files back"), "{said}");
    assert_eq!(new.paths(), old.paths());
    for path in old.paths() {
        assert_eq!(new.file(&path), old.file(&path), "{path}");
    }
}

#[test]
fn a_protected_restore_deletes_each_batchs_opened_copies_before_the_next() {
    let dest = folder();
    let old = FakePhone::new();
    for dir in ["DCIM/Camera", "Documents", "Music"] {
        for name in ["a", "b"] {
            old.put(
                &format!("/sdcard/{dir}/{name}.bin"),
                format!("{dir} {name}"),
            );
        }
    }
    let root = back_up(&old, dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    let new = FakePhone::new();
    new.push_only();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    forget(&root);
    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.paths(), old.paths());
    assert_eq!(new.files_pushed_from_disk(), 6);
    assert_eq!(new.earlier_pushes_left(), [0, 0, 0]);
}

/// Without the direct way, locked files are opened into copies, and files not checked before are
/// hashed, before their push: Stop meanwhile sends none of them.
#[test]
fn stop_while_files_are_made_ready_for_a_push_sends_none_of_them() {
    for locked in [false, true] {
        let dest = folder();
        let (_, root) = backed_up(dest.path());
        if locked {
            set_password(&root, "pw", Scope::All).unwrap();
            protect(&root, &quiet).unwrap();
        }
        let new = FakePhone::new();
        new.push_only();
        let cancel = Cancel::new();
        let _job = cancel.enter();
        new.before_sending(move || cancel.stop());
        let pick = Pick {
            check_before_restore: false,
            ..files_only()
        };

        let said = restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet);

        forget(&root);
        assert_eq!(
            said.unwrap_err(),
            "You stopped the restore. 0 files were copied back and stay on the phone.",
            "locked: {locked}"
        );
        assert_eq!(new.pushed(), Vec::<String>::new(), "locked: {locked}");
        assert_eq!(new.paths(), Vec::<String>::new(), "locked: {locked}");
    }
}

/// A protected backup of 150 files in 2 folders, the phone it was made from, and the folder.
fn protected_150() -> (tempfile::TempDir, FakePhone, std::path::PathBuf) {
    let dest = folder();
    let old = FakePhone::new();
    for i in 0..150 {
        old.put(
            &format!("/sdcard/DCIM/{:02}/IMG_{i:04}.jpg", i / 75),
            format!("photo {i}"),
        );
    }
    let root = back_up(&old, dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    (dest, old, root)
}

#[test]
fn a_protected_restore_sends_every_file_from_the_backup_with_no_plain_copy() {
    let (_dest, old, root) = protected_150();
    let new = FakePhone::new();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    forget(&root);
    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.files_pushed_from_disk(), 0);
    assert_eq!(new.paths(), old.paths());
    for path in old.paths() {
        assert_eq!(new.file(&path), old.file(&path), "{path}");
        assert_eq!(new.time(&path), old.time(&path), "{path}");
    }
}

#[test]
fn files_the_direct_way_fails_for_go_by_push_through_plain_copies() {
    let (_dest, old, root) = protected_150();
    let new = FakePhone::new();
    new.fail_direct_sends();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    forget(&root);
    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.files_pushed_from_disk(), 150);
    assert_eq!(new.paths(), old.paths());
    for path in old.paths() {
        assert_eq!(new.file(&path), old.file(&path), "{path}");
    }
}

#[test]
fn a_protected_message_restore_deletes_each_batchs_opened_pictures_before_the_next() {
    let dest = folder();
    let old = FakePhone::with_helper();
    // One more than a batch of picture messages holds.
    for i in 0..21 {
        old.add_picture_message(
            "+919900054321",
            TIME + i,
            "The view",
            &format!("IMG_{i:04}.jpg"),
            format!("jpeg {i}").as_bytes(),
        );
    }
    let s = adb_backup(&old, "Pixel", dest.path(), all_but_apps(), &quiet).unwrap();
    assert!(s.errors.is_empty(), "{:?}", s.errors);
    set_password(&s.root, "pw", Scope::All).unwrap();
    protect(&s.root, &quiet).unwrap();
    let new = FakePhone::with_helper();
    let pick = messages_only();

    let (said, failed) =
        restore_version(&new, "Pixel", &s.root, pick, None, None, false, &quiet).unwrap();

    forget(&s.root);
    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.picture_messages(), old.picture_messages());
    assert_eq!(new.earlier_pushes_left(), [0, 0]);
}

#[test]
fn a_restore_cut_by_an_unplug_finishes_next_time_without_doubles() {
    let dest = folder();
    let (old, root) = two_batches(dest.path());
    let new = FakePhone::new();
    // The first batch is in place, and the second one's file arrives cut short.
    new.unplug_after_pushes(100);

    let cut = restore_files(&new, &root, None, None, false, &quiet);
    assert!(cut.is_err(), "{cut:?}");
    let first = new
        .paths()
        .iter()
        .filter(|p| old.paths().contains(p))
        .count();
    assert_eq!(first, 100, "{:?}", new.paths());

    new.plug_in();
    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.starts_with("Copied 1 file back"), "{said}");
    assert_eq!(new.paths(), old.paths());
    for path in old.paths() {
        assert_eq!(new.file(&path), old.file(&path), "{path}");
    }
}

#[test]
fn a_restore_unplugged_at_any_push_replaces_and_doubles_nothing() {
    unplugged_at_every_push(|_| {});
}

#[test]
fn a_restore_by_push_alone_unplugged_at_any_push_replaces_and_doubles_nothing() {
    unplugged_at_every_push(FakePhone::push_only);
}

/// Restores to a new phone, made ready with `ways`, unplugged at each push in turn, then again
/// once plugged in.
fn unplugged_at_every_push(ways: fn(&FakePhone)) {
    const MINE: &str = "/sdcard/Documents/b.bin";
    let old = FakePhone::new();
    let (_dest, root) = eight_file_backup(&old);
    let cut_restore = |n: usize| -> bool {
        let new = FakePhone::new();
        ways(&new);
        // The new phone has its own file under a backed-up name.
        new.put(MINE, "made on the new phone");
        let whole = |path: &str| match path {
            MINE => Some(b"made on the new phone".to_vec()),
            _ => old.file(path),
        };
        new.unplug_after_pushes(n);

        let cut = restore_files(&new, &root, None, None, false, &quiet).is_err();

        for path in old.paths() {
            let now = new.file(&path);
            assert!(
                now.is_none() || now == whole(&path),
                "push {n}: {path}: {now:?}"
            );
        }
        assert_eq!(new.file(MINE), whole(MINE), "push {n}");

        new.plug_in();
        let (said, _) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

        // Every file once, whole and dated as it was, and no temporary folder.
        assert_eq!(new.paths(), old.paths(), "push {n}: {said}");
        for path in old.paths() {
            assert_eq!(new.file(&path), whole(&path), "push {n}: {path}");
            assert_eq!(new.time(&path), old.time(&path), "push {n}: {path}");
        }
        let folders = new.folders();
        assert!(
            folders.iter().all(|f| !f.contains(".phone-backup-")),
            "push {n}: {folders:?}"
        );
        cut
    };

    let pushes = (0..).find(|&n| !cut_restore(n)).unwrap();

    assert!(pushes >= 4, "only {pushes} pushes were cut");
}

/// A backup of `count` files, one in each of as many folders of the phone, made from `old`.
fn many_folders(old: &FakePhone, count: usize) -> (tempfile::TempDir, std::path::PathBuf) {
    for i in 0..count {
        // Every tenth name is one Windows cannot hold, so its file has another one in the backup.
        let name = if i % 10 == 0 { "0:1.mp3" } else { "01.mp3" };
        old.put(
            &format!("/sdcard/Music/Artist {i:03}/{name}"),
            format!("song {i}"),
        );
    }
    let dest = folder();
    let root = back_up(old, dest.path());
    (dest, root)
}

#[test]
fn a_restore_of_many_small_folders_asks_the_phone_about_many_at_once() {
    let old = FakePhone::new();
    let (_dest, root) = many_folders(&old, 300);
    let new = FakePhone::new();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.starts_with("Copied 300 files back"), "{said}");
    assert_eq!(new.paths(), old.paths());
    for path in old.paths() {
        assert_eq!(new.file(&path), old.file(&path), "{path}");
        assert_eq!(new.time(&path), old.time(&path), "{path}");
    }
    assert!(new.folders().iter().all(|f| !f.contains(".phone-backup-")));
    // A line of its own for each of three questions a folder would be 900.
    let lines = new.shell_lines();
    assert!(lines.len() < 100, "{} lines", lines.len());
    assert!(lines.iter().all(|l| l.len() <= LINE));
}

#[test]
fn files_of_one_name_in_many_folders_go_back_by_push_alone() {
    let old = FakePhone::new();
    let (_dest, root) = many_folders(&old, 30);
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    for ways in [FakePhone::push_only, FakePhone::fail_direct_sends] {
        let new = FakePhone::new();
        ways(&new);

        let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

        assert_eq!(failed, 0, "{said}");
        assert_eq!(new.files_pushed_from_disk(), 30);
        // No plain copy waits on this computer for the next push.
        assert_eq!(new.earlier_pushes_left(), [0; 30]);
        assert_eq!(new.paths(), old.paths());
        for path in old.paths() {
            assert_eq!(new.file(&path), old.file(&path), "{path}");
            assert_eq!(new.time(&path), old.time(&path), "{path}");
        }
    }
    forget(&root);
}

#[test]
fn the_phone_and_its_card_never_share_a_line_or_a_temporary_folder() {
    let dest = folder();
    let old = FakePhone::new();
    for (i, dir) in ["/sdcard/Music", "/storage/1234-AB/Music", "/sdcard/Music 2"]
        .iter()
        .enumerate()
    {
        // The second folder differs from the first only by the storage. None differs only by a
        // capital: a phone's storage takes two such names for one folder.
        old.put(&format!("{dir}/{i}.mp3"), format!("song {i}"));
    }
    let root = back_up(&old, dest.path());
    let new = FakePhone::new();
    new.put("/storage/1234-AB/Music/2.mp3", "already there");

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.starts_with("Copied 3 files back"), "{said}");
    for path in old.paths() {
        assert_eq!(new.file(&path), old.file(&path), "{path}");
    }
    let lines = new.shell_lines();
    let moves: Vec<&String> = lines.iter().filter(|l| l.contains("mv ")).collect();
    assert_eq!(moves.len(), 2, "{moves:#?}");
    assert!(
        moves
            .iter()
            .all(|l| l.contains("'/sdcard/") != l.contains("'/storage/")),
        "{moves:#?}"
    );
    let mut folders: Vec<String> = new
        .pushed()
        .iter()
        .map(|p| p.rsplit('/').nth(1).unwrap().to_string())
        .collect();
    folders.dedup();
    assert_eq!(folders.len(), 3, "{folders:?}");
}

#[test]
fn a_folder_the_phone_cannot_make_keeps_no_other_from_going_back() {
    let old = FakePhone::new();
    let (_dest, root) = many_folders(&old, 20);
    let new = FakePhone::new();
    new.read_only("/sdcard/Music/Artist 007");

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 1, "{said}");
    assert!(said.starts_with("Copied 19 files back"), "{said}");
    assert!(
        said.contains("the phone could not make the folder /sdcard/Music/Artist 007"),
        "{said}"
    );
    assert!(new.pushed().iter().all(|p| !p.contains("Artist 007")));
}

#[test]
fn files_whose_move_got_no_whole_answer_are_unchecked_not_restored() {
    let old = FakePhone::new();
    let (_dest, root) = many_folders(&old, 20);
    let new = FakePhone::new();
    new.cut_answers_to("mv ");

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 20, "{said}");
    assert!(said.starts_with("Copied 0 files back"), "{said}");
    assert!(
        said.contains("20 files could not be checked on the phone"),
        "{said}"
    );
}

#[test]
fn copies_the_phone_gave_no_whole_checksum_for_never_reach_their_place() {
    let old = FakePhone::new();
    let (_dest, root) = many_folders(&old, 20);
    let new = FakePhone::new();
    new.cut_answers_to("sha256sum \"$@\"");

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 20, "{said}");
    assert!(said.contains("20 files could not be copied"), "{said}");
    assert!(new.paths().is_empty(), "{:?}", new.paths());
}

/// Restores twenty folders to a phone where `upset` goes wrong at shell line `n`, then again once
/// it is over. At no time is a file half there, and a file another app saved stays as it is.
/// Returns whether the first restore still had a line `n`.
fn many_folders_upset(old: &FakePhone, root: &std::path::Path, n: usize, unplug: bool) -> bool {
    const THEIRS: &str = "/sdcard/Music/Artist 013/01.mp3";
    let new = FakePhone::new();
    match unplug {
        true => new.unplug_after_lines(n),
        false => new.save_after_lines(n, THEIRS, "another app's"),
    }

    let first = restore_files(&new, root, None, None, false, &quiet);
    let reached = new.shell_lines().len() > n || !new.connected();
    let as_it_should = |now: &str| {
        for path in new.paths() {
            if path.contains(".phone-backup-") {
                continue;
            }
            let held = new.file(&path);
            let theirs = path == THEIRS && held.as_deref() == Some(b"another app's");
            assert!(theirs || held == old.file(&path), "{now} line {n}: {path}");
        }
    };
    as_it_should("after");
    if !unplug && reached {
        // Saved before its own move, it is never replaced; after, it is the other app's to do.
        assert_eq!(new.file(THEIRS).unwrap(), b"another app's", "line {n}");
    }
    assert_eq!(first.is_err(), unplug && reached, "line {n}: {first:?}");

    new.plug_in();
    let (said, _) = restore_files(&new, root, None, None, false, &quiet).unwrap();

    as_it_should("in the end,");
    assert_eq!(new.paths(), old.paths(), "line {n}: {said}");
    assert!(new.folders().iter().all(|f| !f.contains(".phone-backup-")));
    reached
}

#[test]
fn many_folders_go_back_whole_whatever_line_the_cable_is_pulled_at() {
    let old = FakePhone::new();
    let (_dest, root) = many_folders(&old, 20);

    let lines = (0..).find(|&n| !many_folders_upset(&old, &root, n, true));

    assert!(lines.unwrap() > 10, "{lines:?}");
}

#[test]
fn a_file_another_app_saves_at_any_line_of_a_restore_of_many_folders_stays() {
    let old = FakePhone::new();
    let (_dest, root) = many_folders(&old, 20);

    let lines = (0..).find(|&n| !many_folders_upset(&old, &root, n, false));

    assert!(lines.unwrap() > 10, "{lines:?}");
}

#[test]
fn stop_at_any_step_of_a_restore_of_many_folders_leaves_whole_files_only() {
    let old = FakePhone::new();
    let (_dest, root) = many_folders(&old, 20);
    let steps = [
        "mkdir -p",
        "for f in ",
        "sha256sum \"$@\"",
        "mv ",
        "rm -rf ",
    ];
    for step in steps {
        for push_only in [false, true] {
            let new = FakePhone::new();
            if push_only {
                new.push_only();
            }
            let cancel = Cancel::new();
            new.stop_after_line(step, &cancel);

            let stopped = {
                let _job = cancel.enter();
                restore_files(&new, &root, None, None, false, &quiet).unwrap_err()
            };

            assert!(
                stopped.starts_with("You stopped the restore. "),
                "{step}: {stopped}"
            );
            let there = new.paths();
            assert!(
                stopped.contains(&format!(" {} ", there.len())),
                "{step}: {stopped}, not {}",
                there.len()
            );
            for path in &there {
                assert_eq!(new.file(path), old.file(path), "{step}: {path}");
            }
            assert!(
                new.folders().iter().all(|f| !f.contains(".phone-backup-")),
                "{step}"
            );

            let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();
            assert_eq!(failed, 0, "{step}: {said}");
            assert_eq!(new.paths(), old.paths(), "{step}");
        }
    }
}

#[test]
fn an_unplugged_phone_stops_the_restore_at_the_next_batch() {
    let dest = folder();
    let old = FakePhone::new();
    // Each folder fills a batch.
    for dir in ["DCIM/Camera", "Documents", "Download", "Music"] {
        for i in 0..100 {
            old.put(&format!("/sdcard/{dir}/{i:03}.bin"), dir);
        }
    }
    let root = back_up(&old, dest.path());
    let new = FakePhone::new();
    new.unplug_after_pushes(0);
    let folders = std::cell::RefCell::new(Vec::new());
    let note = |m: phone_backup::job::Msg| {
        if let phone_backup::job::Msg::Progress { now, .. } = m
            && !now.is_empty()
        {
            folders.borrow_mut().push(now);
        }
    };

    let cut = restore_files(&new, &root, None, None, false, &note);

    assert!(cut.is_err(), "{cut:?}");
    assert_eq!(
        *folders.borrow(),
        ["/sdcard/DCIM/Camera", "/sdcard/Documents"]
    );
}

#[test]
fn a_backup_and_restore_of_two_thousand_files_counts_every_one() {
    let dest = folder();
    let old = FakePhone::new();
    for i in 0..2000 {
        old.put(
            &format!("/sdcard/DCIM/Camera/IMG_{i:04}.jpg"),
            format!("photo {i}"),
        );
    }
    let root = back_up(&old, dest.path());
    let new = FakePhone::new();

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.starts_with("Copied 2,000 files back"), "{said}");
    assert_eq!(new.paths().len(), 2000);
    assert_eq!(new.paths(), old.paths());
}

/// Timing runs: `cargo speed`.
mod speed {
    use super::*;

    #[test]
    #[ignore = "timing run"]
    fn twenty_thousand_files_back_up_and_restore_in_time() {
        let dest = folder();
        let old = FakePhone::new();
        for i in 0..20_000 {
            let dir = i / 1000;
            old.put(
                &format!("/sdcard/DCIM/{dir:02}/IMG_{i:05}.jpg"),
                format!("photo {i}"),
            );
        }
        let started = std::time::Instant::now();
        let root = back_up(&old, dest.path());
        let backed_up = started.elapsed();
        let new = FakePhone::new();
        let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();
        let restored = started.elapsed() - backed_up;
        // The way before plan 17 phase 7: every file by push, as through adb.exe alone.
        let by_push = FakePhone::new();
        by_push.push_only();
        let started = std::time::Instant::now();
        restore_files(&by_push, &root, None, None, false, &quiet).unwrap();
        let pushed = started.elapsed();

        eprintln!(
            "20,000 files: backup {backed_up:?}, restore {restored:?}, restore by push alone {pushed:?}"
        );
        assert_eq!(failed, 0, "{said}");
        assert_eq!(new.paths().len(), 20_000);
        assert_eq!(by_push.paths().len(), 20_000);
        assert!(backed_up.as_secs() < 60, "{backed_up:?}");
        assert!(restored.as_secs() < 60, "{restored:?}");
    }

    /// A protected backup of 5,000 small files restored through plain copies, as adb.exe needs
    /// them, then sent from the backup as read, as the direct way sends them.
    #[test]
    #[ignore = "timing run"]
    fn five_thousand_protected_files_restore_through_copies_and_sent_as_read() {
        let dest = folder();
        let old = FakePhone::new();
        for i in 0..5_000 {
            let dir = i / 1000;
            old.put(
                &format!("/sdcard/DCIM/{dir:02}/IMG_{i:05}.jpg"),
                format!("photo {i}"),
            );
        }
        let root = back_up(&old, dest.path());
        set_password(&root, "pw", Scope::All).unwrap();
        protect(&root, &quiet).unwrap();
        let copied = FakePhone::new();
        copied.push_only();
        let sent = FakePhone::new();

        let started = std::time::Instant::now();
        let (said_copied, _) = restore_files(&copied, &root, None, None, false, &quiet).unwrap();
        let through_copies = started.elapsed();
        let started = std::time::Instant::now();
        let (said_sent, _) = restore_files(&sent, &root, None, None, false, &quiet).unwrap();
        let as_read = started.elapsed();

        forget(&root);
        eprintln!(
            "5,000 protected files: restore through plain copies {through_copies:?}, sent as read {as_read:?}"
        );
        assert_eq!(copied.paths().len(), 5_000, "{said_copied}");
        assert_eq!(sent.paths().len(), 5_000, "{said_sent}");
        assert_eq!(sent.files_pushed_from_disk(), 0);
    }
}

/// Restores the files of the backup in `root` to `phone` the way the app does: with the phone
/// taken over, airplane mode marked in `marks`.
fn taken_over(
    phone: &FakePhone,
    root: &std::path::Path,
    marks: &std::path::Path,
) -> Result<(String, usize), String> {
    take_over(phone, marks, false, &quiet, || {
        restore_version(
            phone,
            "Pixel",
            root,
            files_only(),
            None,
            None,
            false,
            &quiet,
        )
    })
}

fn airplane_lines(phone: &FakePhone) -> Vec<String> {
    phone
        .shell_lines()
        .into_iter()
        .filter(|l| l.contains("airplane-mode"))
        .collect()
}

#[test]
fn airplane_mode_is_on_while_files_go_back_and_off_after() {
    let (dest, marks) = (folder(), folder());
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.airplane_mode(false);

    let (said, failed) = taken_over(&new, &root, marks.path()).unwrap();

    assert_eq!(failed, 0, "{said}");
    let pushes = new.airplane_during_pushes();
    assert!(
        !pushes.is_empty() && pushes.iter().all(|on| *on),
        "{pushes:?}"
    );
    assert_eq!(new.airplane_on(), Some(false));
    assert!(!marked(marks.path(), new.serial()));
}

#[test]
fn airplane_mode_the_user_had_on_is_left_on() {
    let (dest, marks) = (folder(), folder());
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.airplane_mode(true);

    taken_over(&new, &root, marks.path()).unwrap();

    assert_eq!(new.airplane_on(), Some(true));
    assert_eq!(airplane_lines(&new), ["cmd connectivity airplane-mode"]);
}

#[test]
fn a_phone_that_cannot_switch_airplane_mode_is_restored_without_it() {
    let (dest, marks) = (folder(), folder());
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();

    let (said, failed) = taken_over(&new, &root, marks.path()).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(new.pushed().len(), 3);
    assert_eq!(airplane_lines(&new), ["cmd connectivity airplane-mode"]);
    assert!(!marked(marks.path(), new.serial()));
}

#[test]
fn a_phone_on_wifi_never_gets_airplane_mode() {
    let (dest, marks) = (folder(), folder());
    let (_, root) = backed_up(dest.path());
    // Airplane mode would cut the Wi-Fi the restore runs over.
    let new = FakePhone::on_wifi();
    new.airplane_mode(false);

    taken_over(&new, &root, marks.path()).unwrap();

    assert_eq!(new.pushed().len(), 3);
    assert!(airplane_lines(&new).is_empty());
}

#[test]
fn a_restore_cut_short_leaves_airplane_mode_for_the_next_connect_to_turn_off() {
    let (dest, marks) = (folder(), folder());
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.airplane_mode(false);
    new.unplug_after_pushes(0);

    let said = taken_over(&new, &root, marks.path()).unwrap_err();

    assert!(said.contains("Airplane mode is still on"), "{said}");
    assert_eq!(new.airplane_on(), Some(true));
    assert!(marked(marks.path(), new.serial()));

    new.plug_in();
    assert_eq!(airplane_left_on(&new, marks.path()), Some(true));
    assert_eq!(new.airplane_on(), Some(false));
    assert!(!marked(marks.path(), new.serial()));
    // Turned off once: the next connect has nothing to do.
    assert_eq!(airplane_left_on(&new, marks.path()), None);
}

#[test]
fn a_restore_that_panics_still_turns_airplane_mode_off() {
    let marks = folder();
    let phone = FakePhone::new();
    phone.airplane_mode(false);

    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        take_over(&phone, marks.path(), false, &quiet, || {
            panic!("a restore that went wrong")
        })
    }));

    assert!(crashed.is_err());
    assert_eq!(phone.airplane_on(), Some(false));
    assert!(!marked(marks.path(), phone.serial()));
}

#[test]
fn a_phone_that_does_not_answer_gets_no_airplane_mode_and_no_mark() {
    let marks = folder();
    let phone = FakePhone::new();
    phone.airplane_mode(false);

    phone.unplug();
    let said = take_over(&phone, marks.path(), false, &quiet, || {
        Ok(("done".into(), 0))
    });

    assert_eq!(said, Ok(("done".into(), 0)));
    assert!(!marked(marks.path(), phone.serial()));
}

#[test]
fn a_reset_phone_gets_its_id_back_from_a_restore_and_backs_up_into_its_folder_again() {
    let dest = folder();
    let (phone, root) = backed_up(dest.path());
    let id = phone.file(ID_FILE).expect("the ID file");
    // A factory reset takes the ID file and gives a new Android ID.
    phone.remove(ID_FILE);
    phone.set_android_id("b2");

    let (said, _) = restore_version(
        &phone,
        "Pixel",
        &root,
        files_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(phone.file(ID_FILE), Some(id));
    assert!(said.contains(ID_PUT_BACK), "{said}");
    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();
    assert_eq!(s.root, root);
}

#[test]
fn a_restore_gives_no_id_where_two_phones_share_the_serial_number() {
    let dest = folder();
    let (phone, root) = backed_up(dest.path());
    put(
        &dest.path().join("Pixel_FAKE0001_2"),
        &[("files/x.txt", "x")],
    );
    phone.remove(ID_FILE);

    restore_version(
        &phone,
        "Pixel",
        &root,
        files_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(phone.file(ID_FILE), None);
}

/// Makes `link` a link to the folder `to`: a junction on Windows, which needs no special right.
fn link_folder(to: &std::path::Path, link: &std::path::Path) {
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(to)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
}

/// A backup folder swapped for a junction to elsewhere after the restore listed it: nothing
/// from elsewhere reaches the phone, by the direct way or by push.
#[test]
fn a_folder_swapped_for_a_link_mid_restore_sends_nothing_from_elsewhere() {
    for push_only in [false, true] {
        let dest = folder();
        let outside = folder();
        let (_, root) = backed_up(dest.path());
        // As long as the backup's photos, so a size check alone cannot tell them apart.
        put(
            outside.path(),
            &[("a.jpg", "secret!"), ("b.jpg", "secret!")],
        );
        let new = FakePhone::new();
        new.drop_sha256sum();
        if push_only {
            new.push_only();
        }
        let camera = root.join("files").join("DCIM").join("Camera");
        let elsewhere = outside.path().to_path_buf();
        new.before_sending(move || {
            fs::rename(&camera, camera.with_file_name("Camera-moved")).unwrap();
            link_folder(&elsewhere, &camera);
        });

        // With the check before a restore off, and a phone that cannot hash, only sizes are
        // checked.
        let pick = Pick {
            apps: false,
            data: false,
            check_before_restore: false,
            ..Pick::default()
        };
        restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap();

        for photo in ["a.jpg", "b.jpg"] {
            let got = new.file(&format!("/sdcard/DCIM/Camera/{photo}"));
            assert_ne!(
                got.as_deref(),
                Some(&b"secret!"[..]),
                "push only: {push_only}"
            );
        }
    }
}

/// Two phones of one model with the same generic serial share one backup folder, so the new
/// phone's safety backup writes over what the check showed. The transfer looks again after the
/// safety backup and moves nothing.
#[test]
fn a_backup_changed_by_the_safety_backup_makes_the_transfer_ask_for_a_new_check() {
    let dest = folder();
    let old = FakePhone::new();
    old.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    let new = FakePhone::new();
    new.put("/sdcard/DCIM/Camera/a.jpg", "the new phone's own a");
    transfer_rejects_changed_backup(&old, &new, dest.path(), "Old", true, |_, _| {});
}

#[test]
fn lines_that_climb_out_of_a_backups_lists_are_never_followed() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo a");
    let root = back_up(&phone, dest.path());
    phone.put_at("/sdcard/DCIM/a.jpg", "photo a, edited", TIME + 60);
    back_up(&phone, dest.path());
    // A file beside the backup, which no list may lead to.
    fs::write(dest.path().join("secret.txt"), "secret").unwrap();
    let secret_sum = phone_backup::backup::sha256(&dest.path().join("secret.txt")).unwrap();
    let append = |name: &str, more: &str| {
        let path = root.join(name);
        let text = fs::read_to_string(&path).unwrap_or_default();
        fs::write(&path, text + more).unwrap();
    };
    append(
        "checksums.sha256",
        &format!("{secret_sum}  ../secret.txt\n{secret_sum}  files/../../secret.txt\n"),
    );
    append(
        "renamed.txt",
        "../secret.txt\t/sdcard/secret.txt\nfiles/DCIM/a.jpg\t/sdcard/../../data/a.jpg\n",
    );
    let run = runs(&root).last().unwrap().name.clone();
    let record = root.join("history").join(&run).join("run.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&record).unwrap()).unwrap();
    json["replaced"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"path": "../../secret.txt", "size": 6, "sha256": secret_sum}));
    fs::write(&record, json.to_string()).unwrap();

    let new = FakePhone::new();
    let (said, _) = restore_files(&new, &root, None, None, false, &quiet).unwrap();
    let older = FakePhone::new();
    let first = runs(&root)[0].name.clone();
    restore_version(
        &older,
        "Pixel",
        &root,
        files_only(),
        None,
        Some(&first),
        false,
        &quiet,
    )
    .unwrap();

    for phone in [&new, &older] {
        assert!(
            phone.paths().iter().all(|p| p.starts_with("/sdcard/")),
            "{:?}",
            phone.paths()
        );
        for path in phone.paths() {
            assert_ne!(phone.file(&path).as_deref(), Some(&b"secret"[..]), "{path}");
        }
    }
    assert!(
        said.contains("not safe to write to, for example /sdcard/../../data/a.jpg"),
        "{said}"
    );
    assert_eq!(runs(&root).last().unwrap().bad_paths, 1);
    let verified = phone_backup::backup::verify(&root, &quiet);
    let verified = verified.unwrap_or_else(|e| e);
    assert!(!verified.starts_with("All "), "{verified}");
}

/// A backup made on one system and read on the other: the Windows and Linux CI jobs each make one
/// and read the other's ("Backups across systems" in .github/workflows/ci.yml). Names Windows
/// cannot hold, a name longer in bytes than in letters, contacts, calls, calendar and texts must
/// all come back to a phone as they were, whichever system made the backup.
mod across_systems {
    use super::quiet;
    use crate::common::{FakePhone, TIME, all_but_apps};
    use phone_backup::backup::{Pick, adb_backup, verify};
    use phone_backup::library::saved_backups;
    use phone_backup::restore::restore_version;
    use std::path::PathBuf;

    /// The same phone on both systems, built afresh each time.
    fn phone() -> FakePhone {
        let ms = TIME * 1000;
        let phone = FakePhone::with_helper();
        phone.put("/sdcard/DCIM/Camera/IMG_0001.jpg", "photo");
        phone.put("/sdcard/Download/CON.txt", "a device name on Windows");
        phone.put("/sdcard/Download/what?.txt", "a character Windows refuses");
        phone.put(
            "/sdcard/Download/a:b/inside.txt",
            "inside a folder Windows refuses",
        );
        phone.put("/sdcard/Download/draft.", "a name ending in a dot");
        phone.put(
            // Three bytes a letter: within what both systems' drives hold, so the folder copies
            // across as it is.
            &format!("/sdcard/Documents/{}.txt", "名".repeat(80)),
            "long",
        );
        phone.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);
        phone.add_call("+919845012345", ms, 42, 1);
        phone.add_event("Dentist", ms, ms + 3_600_000, "");
        phone.add_text("+919845012345", ms, 1, "Running late");
        phone
    }

    fn folder_in(var: &str) -> PathBuf {
        std::env::var_os(var)
            .map(PathBuf::from)
            .unwrap_or_else(|| panic!("set {var} to the folder of backups"))
    }

    #[test]
    #[ignore = "makes a backup for the other system's CI job: set PB_ACROSS_OUT to a new folder"]
    fn makes_a_backup_for_the_other_system() {
        let out = folder_in("PB_ACROSS_OUT");
        std::fs::create_dir_all(&out).unwrap();
        let s = adb_backup(&phone(), "Pixel", &out, all_but_apps(), &quiet).unwrap();
        assert!(s.errors.is_empty(), "{:?}", s.errors);
    }

    #[test]
    #[ignore = "reads the other system's CI backup: set PB_ACROSS_IN to its folder of backups"]
    fn a_backup_made_on_the_other_system_restores_as_it_was() {
        let found = saved_backups(&folder_in("PB_ACROSS_IN"));
        assert_eq!(found.len(), 1, "one backup, from the other system");
        let root = &found[0].path;
        assert_eq!(found[0].personal, [true; 4]);

        let checked = verify(root, &quiet).unwrap();
        assert!(checked.starts_with("All "), "{checked}");

        let old = phone();
        let new = FakePhone::with_helper();
        let pick = Pick {
            data: true,
            ..all_but_apps()
        };
        let (said, failed) =
            restore_version(&new, "Pixel", root, pick, None, None, false, &quiet).unwrap();
        assert_eq!(failed, 0, "{said}");
        assert_eq!(new.paths(), old.paths(), "{said}");
        for path in old.paths() {
            assert_eq!(new.file(&path), old.file(&path), "{path}");
        }
        assert_eq!(new.contacts(), old.contacts());
        assert_eq!(new.calls(), old.calls());
        assert_eq!(new.events(), old.events());
        assert_eq!(new.texts(), old.texts());
    }
}

/// Runs a restore check of `pick` from `root` to `phone` and keeps the preview rows it sends.
fn preview(phone: &FakePhone, root: &std::path::Path, pick: Pick) -> Vec<Row> {
    let rows = std::cell::RefCell::new(Vec::new());
    let keep = |msg: Msg| {
        if let Msg::Preview(row) = msg {
            rows.borrow_mut().push(row);
        }
    };
    restore_version(phone, "Pixel", root, pick, None, None, true, &keep).unwrap();
    rows.into_inner()
}

#[test]
fn a_restore_check_counts_what_each_kind_would_add_and_changes_nothing() {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    new.add_contact(
        "Asha Rao",
        &[
            ("phone_v2", "+91 98450 12345"),
            ("email_v2", "asha@example.com"),
        ],
    );
    let pick = Pick {
        personal: [true, true, true, false],
        ..personal_only()
    };

    let rows = preview(&new, &root, pick);

    let contacts = rows.iter().find(|r| r.kind == "Contacts").unwrap();
    assert_eq!(contacts.part, Part::Personal(0));
    assert_eq!(
        (contacts.in_backup, contacts.already, contacts.add),
        (2, 1, 1)
    );
    assert_eq!(contacts.examples, ["Dev Menon"]);
    let calls = rows.iter().find(|r| r.kind == "Call history").unwrap();
    assert_eq!((calls.in_backup, calls.already, calls.add), (2, 0, 2));
    let calendar = rows.iter().find(|r| r.kind == "Calendar").unwrap();
    assert_eq!(calendar.add, 2);
    assert!(
        calendar.examples.contains(&"Dentist".to_string()),
        "{calendar:?}"
    );
    assert_eq!(new.contacts().len(), 1);
    assert!(new.calls().is_empty());
    assert!(new.events().is_empty());
}

#[test]
fn the_files_a_restore_check_counts_are_the_files_the_restore_copies() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let new = FakePhone::new();
    new.put("/sdcard/DCIM/Camera/a.jpg", "photo a");

    let rows = preview(&new, &root, files_only());

    let files = rows.iter().find(|r| r.part == Part::Files).unwrap();
    assert_eq!((files.in_backup, files.already, files.add), (3, 1, 2));
    assert_eq!(files.bytes, Some(("photo b".len() + "notes".len()) as u64));
    assert_eq!(new.paths().len(), 1);

    restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();
    assert_eq!(new.paths().len(), 1 + files.add);
}

/// A restore cut off partway adds only what is still missing when run again.
#[test]
fn a_personal_restore_cut_short_adds_only_the_rest_when_run_again() {
    let dest = folder();
    let (old, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    new.hang_up_after_insert();

    let cut = restore_version(
        &new,
        "Pixel",
        &root,
        personal_only(),
        None,
        None,
        false,
        &quiet,
    );
    let added_before_the_cut = new.contacts();
    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        personal_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert!(
        cut.as_ref().map_or(true, |(_, failed)| *failed > 0),
        "{cut:?}"
    );
    assert_eq!(added_before_the_cut, old.contacts());
    assert_eq!(failed, 0, "{said}");
    assert!(said.contains("Contacts: added 0 of 2."), "{said}");
    assert!(said.contains("Call history: added 2 of 2."), "{said}");
    assert_eq!(new.contacts(), old.contacts());
    assert_eq!(new.calls(), old.calls());
    assert_eq!(new.events(), old.events());
    assert_eq!(new.texts(), old.texts());
}

/// Runs `job` on a thread under `cancel`, paused before it starts, and while it waits swaps in
/// another phone, then resumes it.
fn restore_paused<T: Send>(
    cancel: &Cancel,
    phone: &FakePhone,
    other: &FakePhone,
    job: impl FnOnce() -> T + Send,
) -> T {
    cancel.pause(true);
    while_paused(cancel, |_| phone.swap_with(other), job)
}

#[test]
fn another_phone_at_resume_ends_a_paused_file_restore_without_writing_to_it() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let phone = FakePhone::new();
    let other = FakePhone::new();
    other.set_android_id("a1b2c3d4e5f60002");
    let cancel = Cancel::new();

    let ended = restore_paused(&cancel, &phone, &other, || {
        restore_files(&phone, &root, None, None, false, &quiet)
    });

    assert_eq!(ended.unwrap_err(), JobError::AnotherPhone.to_string());
    assert!(phone.paths().is_empty(), "{:?}", phone.paths());
    assert!(phone.pushed().is_empty(), "{:?}", phone.pushed());
    assert!(phone.folders().is_empty(), "{:?}", phone.folders());
}

#[test]
fn another_phone_at_resume_ends_a_paused_apps_restore_and_installs_nothing() {
    let dest = folder();
    let root = apps_backed_up(dest.path());
    let phone = FakePhone::new();
    let other = FakePhone::new();
    other.set_android_id("a1b2c3d4e5f60002");
    let cancel = Cancel::new();

    let ended = restore_paused(&cancel, &phone, &other, || {
        restore_apps(&phone, &root, None, false, &quiet)
    });

    assert_eq!(ended.unwrap_err(), JobError::AnotherPhone.to_string());
    assert!(phone.installed().is_empty(), "{:?}", phone.installed());
    assert!(phone.paths().is_empty(), "{:?}", phone.paths());
}

#[test]
fn another_phone_at_resume_ends_a_paused_personal_restore_and_adds_nothing() {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let phone = FakePhone::with_helper();
    let other = FakePhone::with_helper();
    other.set_android_id("a1b2c3d4e5f60002");
    let cancel = Cancel::new();
    let pick = Pick {
        personal: [true, false, false, false],
        ..personal_only()
    };

    let ended = restore_paused(&cancel, &phone, &other, || {
        restore_version(&phone, "Pixel", &root, pick, None, None, false, &quiet)
    });

    let another = JobError::AnotherPhone.to_string();
    assert!(ended.unwrap_err().contains(&another));
    assert!(phone.contacts().is_empty(), "{:?}", phone.contacts());
    assert!(phone.texts().is_empty(), "{:?}", phone.texts());
}

#[test]
fn another_phone_at_resume_with_another_id_file_ends_a_file_restore() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let phone = FakePhone::new();
    phone.set_id_file("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let other = FakePhone::new();
    other.set_id_file("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    let cancel = Cancel::new();

    let ended = restore_paused(&cancel, &phone, &other, || {
        restore_files(&phone, &root, None, None, false, &quiet)
    });

    assert_eq!(ended.unwrap_err(), JobError::AnotherPhone.to_string());
    assert!(phone.paths().is_empty(), "{:?}", phone.paths());
}

#[test]
fn a_phone_that_does_not_answer_at_resume_counts_as_disconnected() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let phone = FakePhone::new();
    let cancel = Cancel::new();
    cancel.pause(true);

    let ended = while_paused(
        &cancel,
        |_| phone.unplug(),
        || restore_files(&phone, &root, None, None, false, &quiet),
    );

    let err = ended.unwrap_err();
    let another = JobError::AnotherPhone.to_string();
    assert!(err.contains("The phone was disconnected"), "{err}");
    assert!(!err.contains(&another), "{err}");
}

#[test]
fn a_restore_goes_on_after_two_pauses_until_another_phone_is_swapped_in() {
    let dest = folder();
    let (_, root) = two_batches(dest.path());
    let phone = FakePhone::new();
    let other = FakePhone::new();
    other.set_android_id("a1b2c3d4e5f60002");
    let cancel = Cancel::new();
    cancel.pause(true);
    let (paused_tx, paused_rx) = std::sync::mpsc::channel();
    let report = |m: Msg| {
        if matches!(&m, Msg::Progress { now, .. } if now == "/sdcard/Documents") {
            cancel.pause(true);
            let _ = paused_tx.send(());
        }
    };

    let ended = while_paused(
        &cancel,
        |done| {
            cancel.pause(false);
            loop {
                match paused_rx.try_recv() {
                    Ok(()) => break,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        panic!("the job ended before it paused again");
                    }
                }
                if !matches!(done.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                    panic!("the job ended before it paused again");
                }
                std::thread::yield_now();
            }
            wait_until_paused(&cancel, done);
            phone.swap_with(&other);
        },
        || restore_files(&phone, &root, None, None, false, &report),
    );

    assert_eq!(ended.unwrap_err(), JobError::AnotherPhone.to_string());
    assert!(!phone.paths().iter().any(|p| p.contains("Documents")));
}

#[test]
fn a_phone_swapped_when_pause_is_pressed_in_a_message_is_caught() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let phone = FakePhone::new();
    let other = FakePhone::new();
    other.set_android_id("a1b2c3d4e5f60002");
    let cancel = Cancel::new();
    let swapped = std::cell::Cell::new(false);
    let stop = std::sync::atomic::AtomicBool::new(false);
    let _job = cancel.enter();

    let ended = std::thread::scope(|scope| {
        struct StopOnDrop<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for StopOnDrop<'_> {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let stop_guard = StopOnDrop(&stop);
        let resumer = std::cell::RefCell::new(None);
        let report = |m: Msg| {
            if matches!(&m, Msg::Progress { now, .. } if !now.is_empty()) && !swapped.replace(true)
            {
                cancel.pause(true);
                phone.swap_with(&other);
                let c = cancel.clone();
                let stop = &stop;
                *resumer.borrow_mut() = Some(scope.spawn(move || {
                    while c.waiting() == 0 && !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        std::thread::yield_now();
                    }
                    if c.waiting() > 0 {
                        c.pause(false);
                    }
                }));
            }
        };
        let ended = restore_files(&phone, &root, None, None, false, &report);
        drop(stop_guard);
        if let Some(resumer) = resumer.into_inner() {
            resumer.join().expect("the resume thread");
        }
        ended
    });

    assert_eq!(ended.unwrap_err(), JobError::AnotherPhone.to_string());
    assert!(phone.paths().is_empty(), "{:?}", phone.paths());
}

#[test]
fn another_phone_at_resume_keeps_the_airplane_mark_for_the_right_phone() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let marks = folder();
    let phone = FakePhone::new();
    phone.airplane_mode(false);
    let other = FakePhone::new();
    other.set_android_id("a1b2c3d4e5f60002");
    other.airplane_mode(true);
    let cancel = Cancel::new();

    let ended = restore_paused(&cancel, &phone, &other, || {
        take_over(&phone, marks.path(), false, &quiet, || {
            restore_version(
                &phone,
                "Pixel",
                &root,
                files_only(),
                None,
                None,
                false,
                &quiet,
            )
        })
    });

    let another = JobError::AnotherPhone.to_string();
    assert!(ended.unwrap_err().contains(&another));
    assert_eq!(phone.airplane_on(), Some(true));
    assert!(marked(marks.path(), phone.serial()));
}

#[test]
fn another_phone_at_resume_keeps_the_stay_awake_mark_for_the_right_phone() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let marks = folder();
    let phone = FakePhone::new();
    phone.set_stay_on(Some(2));
    let other = FakePhone::new();
    other.set_android_id("a1b2c3d4e5f60002");
    other.set_stay_on(Some(1));
    let cancel = Cancel::new();

    let ended = restore_paused(&cancel, &phone, &other, || {
        let _awake = stay_awake(&phone, marks.path());
        restore_files(&phone, &root, None, None, false, &quiet)
    });

    assert_eq!(ended.unwrap_err(), JobError::AnotherPhone.to_string());
    assert_eq!(phone.stay_on(), Some(1));
    assert!(marks.path().join(phone.id()).exists());
}

#[test]
fn swapping_one_phone_in_a_job_still_puts_stay_awake_back_on_the_other() {
    let dest = folder();
    let (_, root) = backed_up(dest.path());
    let marks = folder();
    let untouched = FakePhone::named("adb-from", "FROM0001");
    untouched.set_stay_on(Some(2));
    let phone = FakePhone::named("adb-to", "TO0001");
    phone.set_stay_on(Some(2));
    let other = FakePhone::named("adb-to", "TO0001");
    other.set_android_id("a1b2c3d4e5f60002");
    other.set_stay_on(Some(1));
    let cancel = Cancel::new();

    let ended = restore_paused(&cancel, &phone, &other, || {
        let _awake = (
            stay_awake(&untouched, marks.path()),
            stay_awake(&phone, marks.path()),
        );
        restore_files(&phone, &root, None, None, false, &quiet)
    });

    assert_eq!(ended.unwrap_err(), JobError::AnotherPhone.to_string());
    assert_eq!(phone.stay_on(), Some(1), "swapped phone is left alone");
    assert_eq!(
        untouched.stay_on(),
        Some(2),
        "the other phone gets its setting back"
    );
    assert!(!marks.path().join(untouched.id()).exists());
}

#[test]
fn a_restore_tells_which_of_its_parts_are_all_on_the_phone() {
    let dest = folder();
    let (_, root) = personal_backed_up(dest.path());
    let new = FakePhone::with_helper();
    new.messages_app("Messages");
    new.user_when_asked(Asked::Refuses);
    let told = std::cell::RefCell::new(Vec::new());

    let ended = restore_version(
        &new,
        "Pixel",
        &root,
        personal_only(),
        None,
        None,
        false,
        &|m| match m {
            Msg::Onto => assert!(told.borrow().is_empty(), "said before any part is done"),
            Msg::Back(part, whole) => told.borrow_mut().push((part, whole)),
            _ => {}
        },
    );

    assert!(ended.is_err(), "{ended:?}");
    let told = told.into_inner();
    for kind in 0..3 {
        assert!(told.contains(&(Part::Personal(kind), true)), "{told:?}");
    }
    assert!(!told.contains(&(Part::Personal(3), true)), "{told:?}");
}
