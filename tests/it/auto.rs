//! Backup on plug-in: before it starts, it finds the phone's backup folder, the choices it backs
//! up with and whether the backup drive has room for what is new, writing nothing.

use crate::common::{FakePhone, back_up, folder};
use phone_backup::auto::look;
use phone_backup::backup::{PHONE_ID, Pick};
use phone_backup::estimate::Room;
use std::fs;
use std::path::{Path, PathBuf};

/// Choices for every backup folder: each one counts as chosen to back itself up.
fn every_folder(_: &Path) -> Option<Pick> {
    Some(Pick::default())
}

#[test]
fn a_phone_never_backed_up_here_cannot_back_itself_up() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");

    let found = look(&phone, "Pixel", &[dest.path().into()], every_folder, |_| {
        Ok((vec![("DCIM/a.jpg".into(), 5)], 0))
    })
    .unwrap();

    assert_eq!(found, None);
    assert!(std::fs::read_dir(dest.path()).unwrap().next().is_none());
}

#[test]
fn a_phone_backed_up_before_finds_its_folder() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let root = back_up(&phone, dest.path());

    let found = look(&phone, "Pixel", &[dest.path().into()], every_folder, |_| {
        Ok((vec![("DCIM/a.jpg".into(), "photo".len() as u64)], 0))
    })
    .unwrap()
    .unwrap();

    assert_eq!(found.root, root);
    assert_eq!(found.dest(), dest.path());
    assert!(
        matches!(
            found.room,
            Room::Fits { .. } | Room::Tight { .. } | Room::Unknown
        ),
        "{:?}",
        found.room
    );
}

#[test]
fn a_backup_by_itself_finds_an_old_renamed_folder_by_its_android_id() {
    let dest = folder();
    let phone = FakePhone::new();
    let old = dest.path().join("Holiday photos");
    fs::create_dir_all(old.join("files")).unwrap();
    fs::write(old.join("files/a.txt"), "a").unwrap();
    fs::write(old.join("report.txt"), "report").unwrap();
    fs::write(old.join(PHONE_ID), "a1b2c3d4e5f60001\n").unwrap();

    let found = look(
        &phone,
        "Pixel",
        &[dest.path().into()],
        |folder| (folder == old).then(Pick::default),
        |_| Ok((Vec::new(), 0)),
    )
    .unwrap()
    .expect("the old renamed folder is found");

    assert_eq!(found.root, old);
}

#[test]
fn a_backup_by_itself_waits_with_words_when_a_folder_has_no_settling_id() {
    let dest = folder();
    let phone = FakePhone::named("adb-a", "0123456789ABCDEF");
    phone.set_android_id("androidA");
    let old = dest.path().join("Pixel_0123456789ABCDEF");
    fs::create_dir_all(old.join("files")).unwrap();
    fs::write(old.join("files/a.txt"), "a").unwrap();
    fs::write(old.join("report.txt"), "report").unwrap();

    let err = look(
        &phone,
        "Pixel",
        &[dest.path().into()],
        |folder| (folder == old).then(Pick::default),
        |_| Ok((Vec::new(), 0)),
    )
    .unwrap_err();

    assert!(err.contains("may be another phone's"), "{err}");
    assert!(err.contains(&old.display().to_string()), "{err}");
}

#[test]
fn a_folder_not_chosen_to_back_itself_up_is_passed_over() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    back_up(&phone, dest.path());

    let found = look(
        &phone,
        "Pixel",
        &[dest.path().into()],
        |_| None,
        |_| Ok((Vec::new(), 0)),
    )
    .unwrap();

    assert_eq!(found, None);
}

#[test]
fn the_phone_backs_up_into_the_drive_and_with_the_choices_it_was_chosen_with() {
    let (old_drive, new_drive) = (folder(), folder());
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let root = back_up(&phone, old_drive.path());
    let photos_only = Pick {
        apps: false,
        data: false,
        folders: ["DCIM".to_string()].into(),
        ..Pick::default()
    };
    let chosen = root.clone();
    let dests: Vec<PathBuf> = vec![new_drive.path().into(), old_drive.path().into()];

    let found = look(
        &phone,
        "Pixel",
        &dests,
        |folder| (folder == chosen).then(|| photos_only.clone()),
        |_| Ok((Vec::new(), 0)),
    )
    .unwrap()
    .unwrap();

    assert_eq!(found.root, root);
    assert_eq!(found.dest(), old_drive.path());
    assert!(found.pick == photos_only);
    assert!(
        std::fs::read_dir(new_drive.path())
            .unwrap()
            .next()
            .is_none(),
        "looking writes nothing"
    );
}

#[test]
fn more_new_files_than_the_drive_holds_is_short_of_room() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    back_up(&phone, dest.path());

    let asked = std::cell::Cell::new(None);
    let found = look(
        &phone,
        "Pixel",
        &[dest.path().into()],
        every_folder,
        |files| {
            asked.set(Some(files));
            Ok((vec![("DCIM/huge.mp4".into(), u64::MAX / 2)], 0))
        },
    )
    .unwrap()
    .unwrap();

    assert_eq!(asked.get(), Some(true), "files are wanted and said so");
    assert!(
        matches!(found.room, Room::Short { .. } | Room::Unknown),
        "{:?}",
        found.room
    );
}

#[test]
fn only_contacts_never_reads_sizes_and_checks_room_for_nothing_new() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let root = back_up(&phone, dest.path());
    let contacts_only = Pick {
        files: false,
        apps: false,
        data: true,
        kinds: [false; 5],
        personal: [true, false, false, false],
        ..Pick::default()
    };
    let called = std::cell::Cell::new(false);

    let found = look(
        &phone,
        "Pixel",
        &[dest.path().into()],
        |folder| (folder == root).then(|| contacts_only.clone()),
        |_| {
            called.set(true);
            Ok((vec![("DCIM/a.jpg".into(), 5)], 10))
        },
    )
    .unwrap()
    .unwrap();

    assert!(!called.get(), "no sizes are read for contacts alone");
    // The drive's free room changes while other tests write, so only the kind is known.
    let known = phone_backup::disk::space_on(dest.path()).is_some();
    assert_eq!(
        !matches!(found.room, Room::Unknown),
        known,
        "the room is still looked at: {:?}",
        found.room
    );
}

#[test]
fn apps_only_asks_for_sizes_without_files() {
    let dest = folder();
    let phone = FakePhone::new();
    let root = back_up(&phone, dest.path());
    let apps_only = Pick {
        files: false,
        apps: true,
        data: false,
        kinds: [false; 5],
        ..Pick::default()
    };
    let asked = std::cell::Cell::new(None);

    look(
        &phone,
        "Pixel",
        &[dest.path().into()],
        |folder| (folder == root).then(|| apps_only.clone()),
        |files| {
            asked.set(Some(files));
            Ok((vec![("DCIM/a.jpg".into(), 5)], u64::MAX / 2))
        },
    )
    .unwrap()
    .unwrap();

    assert_eq!(asked.get(), Some(false));
}

#[test]
fn sizes_the_phone_does_not_give_leave_the_room_unknown() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    back_up(&phone, dest.path());

    let found = look(&phone, "Pixel", &[dest.path().into()], every_folder, |_| {
        Err("The phone did not answer.".into())
    })
    .unwrap()
    .unwrap();

    assert_eq!(found.room, Room::Unknown);
}

#[test]
fn apps_picked_and_too_big_for_the_drive_are_short_of_room() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let root = back_up(&phone, dest.path());
    let apps_only = Pick {
        files: false,
        apps: true,
        data: false,
        ..Pick::default()
    };

    let found = look(
        &phone,
        "Pixel",
        &[dest.path().into()],
        |folder| (folder == root).then(|| apps_only.clone()),
        |_| Ok((vec![("DCIM/a.jpg".into(), 5)], u64::MAX / 2)),
    )
    .unwrap()
    .unwrap();

    assert!(found.pick == apps_only);
    let known = phone_backup::disk::space_on(dest.path()).is_some();
    assert!(
        matches!(found.room, Room::Short { .. }) || (!known && found.room == Room::Unknown),
        "{:?}",
        found.room
    );
}

#[test]
fn apps_are_not_counted_when_not_picked() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let root = back_up(&phone, dest.path());
    let files_only = Pick {
        apps: false,
        data: false,
        ..Pick::default()
    };

    let found = look(
        &phone,
        "Pixel",
        &[dest.path().into()],
        |folder| (folder == root).then(|| files_only.clone()),
        |_| Ok((vec![("DCIM/a.jpg".into(), 5)], u64::MAX / 2)),
    )
    .unwrap()
    .unwrap();

    let known = phone_backup::disk::space_on(dest.path()).is_some();
    assert!(
        matches!(found.room, Room::Fits { .. } | Room::Tight { .. })
            || (!known && found.room == Room::Unknown),
        "{:?}",
        found.room
    );
}

#[test]
fn a_backup_that_holds_only_apps_still_gives_a_room_when_the_drive_says() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let root = back_up(&phone, dest.path());
    std::fs::remove_dir_all(root.join("files")).unwrap();

    let found = look(
        &phone,
        "Pixel",
        &[dest.path().into()],
        |folder| (folder == root).then(Pick::default),
        |_| Ok((vec![("DCIM/a.jpg".into(), 5)], 0)),
    )
    .unwrap()
    .unwrap();

    let known = phone_backup::disk::space_on(dest.path()).is_some();
    assert!(
        !matches!(found.room, Room::Unknown) || !known,
        "{:?}",
        found.room
    );
}
