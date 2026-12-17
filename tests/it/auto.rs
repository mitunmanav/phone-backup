//! Backup on plug-in: before it starts, it finds the phone's backup folder and whether the
//! backup drive has room for what is new, writing nothing.

use crate::common::{FakePhone, back_up, folder};
use phone_backup::auto::look;
use phone_backup::backup::Pick;
use phone_backup::estimate::Room;

#[test]
fn a_phone_never_backed_up_here_cannot_back_itself_up() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");

    let found = look(&phone, "Pixel", dest.path(), &Pick::default(), || {
        Ok(vec![("DCIM/a.jpg".into(), 5)])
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

    let found = look(&phone, "Pixel", dest.path(), &Pick::default(), || {
        Ok(vec![("DCIM/a.jpg".into(), "photo".len() as u64)])
    })
    .unwrap()
    .unwrap();

    assert_eq!(found.root, root);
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
fn more_new_files_than_the_drive_holds_is_short_of_room() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    back_up(&phone, dest.path());

    let found = look(&phone, "Pixel", dest.path(), &Pick::default(), || {
        Ok(vec![("DCIM/huge.mp4".into(), u64::MAX / 2)])
    })
    .unwrap()
    .unwrap();

    assert!(
        matches!(found.room, Room::Short { .. } | Room::Unknown),
        "{:?}",
        found.room
    );
}

#[test]
fn sizes_the_phone_does_not_give_leave_the_room_unknown() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    back_up(&phone, dest.path());

    let found = look(&phone, "Pixel", dest.path(), &Pick::default(), || {
        Err("The phone did not answer.".into())
    })
    .unwrap()
    .unwrap();

    assert_eq!(found.room, Room::Unknown);
}
