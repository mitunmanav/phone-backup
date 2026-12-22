//! Phone manager: the phone's files listed, copied to this computer and back, renamed, moved,
//! put in new folders and deleted, on the fake phone, never outside shared storage.

use crate::common::{FakePhone, folder};
use phone_backup::manage::{
    Tree, copy_to_pc, copy_to_phone, delete, move_into, new_folder, rename,
};
use std::fs;

fn quiet(_: phone_backup::job::Msg) {}

/// A phone with two camera photos, a download and a note.
fn phone() -> FakePhone {
    let phone = FakePhone::new();
    phone.put_at(
        "/sdcard/DCIM/Camera/IMG_1.jpg",
        "first photo",
        1_765_000_000,
    );
    phone.put_at("/sdcard/DCIM/Camera/IMG_2.jpg", "second", 1_765_100_000);
    phone.put("/sdcard/Download/menu.pdf", "menu");
    phone.put("/sdcard/notes.txt", "milk, eggs");
    phone
}

#[test]
fn the_phone_is_listed_once_into_folders_with_sizes() {
    let phone = phone();

    let tree = Tree::read(&phone).unwrap();

    assert_eq!(tree.roots()[0], "/sdcard");
    let top: Vec<(String, bool, u64)> = tree
        .items("/sdcard")
        .into_iter()
        .map(|i| (i.name, i.folder, i.size))
        .collect();
    assert_eq!(
        top,
        [
            ("DCIM".to_string(), true, 17),
            ("Download".to_string(), true, 4),
            ("notes.txt".to_string(), false, 10)
        ]
    );
}

#[test]
fn a_folder_copies_to_this_computer_whole_beside_what_is_there() {
    let phone = phone();
    let tree = Tree::read(&phone).unwrap();
    let to = folder();
    fs::create_dir(to.path().join("Camera")).unwrap();
    fs::write(to.path().join("Camera").join("IMG_1.jpg"), "my own edit").unwrap();

    let files = tree.files_of(&["/sdcard/DCIM/Camera".into()]);
    let done = copy_to_pc(&phone, &files, "/sdcard/DCIM", to.path(), &quiet);

    assert_eq!(done.copied, 2, "{:?}", done.failed);
    let camera = to.path().join("Camera");
    assert_eq!(fs::read(camera.join("IMG_1.jpg")).unwrap(), b"my own edit");
    assert_eq!(
        fs::read(camera.join("IMG_1 (2).jpg")).unwrap(),
        b"first photo"
    );
    assert_eq!(fs::read(camera.join("IMG_2.jpg")).unwrap(), b"second");
}

#[test]
fn a_copy_cut_off_by_the_cable_leaves_no_half_file() {
    let phone = phone();
    let tree = Tree::read(&phone).unwrap();
    let to = folder();
    phone.unplug_after_pulls(1);

    let files = tree.files_of(&["/sdcard/DCIM".into()]);
    let done = copy_to_pc(&phone, &files, "/sdcard", to.path(), &quiet);

    assert_eq!(done.copied, 1);
    assert_eq!(done.failed.len(), 1, "{:?}", done.failed);
    let left: Vec<_> = fs::read_dir(to.path().join("DCIM").join("Camera"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(left, ["IMG_1.jpg"]);
}

#[test]
fn files_and_folders_from_this_computer_arrive_and_never_replace_the_phones() {
    let phone = phone();
    let mut tree = Tree::read(&phone).unwrap();
    let here = folder();
    let trip = here.path().join("Trip");
    fs::create_dir_all(trip.join("Day 1")).unwrap();
    fs::write(trip.join("Day 1").join("beach.jpg"), "beach").unwrap();
    fs::write(here.path().join("menu.pdf"), "a newer menu").unwrap();

    let done = copy_to_phone(
        &phone,
        &mut tree,
        &[trip, here.path().join("menu.pdf")],
        "/sdcard/Download",
        &quiet,
    )
    .unwrap();

    assert_eq!(done.copied, 1);
    assert_eq!(done.failed.len(), 1, "{:?}", done.failed);
    assert!(done.failed[0].starts_with("menu.pdf"));
    assert_eq!(
        phone
            .file("/sdcard/Download/Trip/Day 1/beach.jpg")
            .as_deref(),
        Some(&b"beach"[..])
    );
    assert_eq!(
        phone.file("/sdcard/Download/menu.pdf").as_deref(),
        Some(&b"menu"[..])
    );
    assert!(tree.has("/sdcard/Download/Trip/Day 1/beach.jpg"));
}

#[test]
fn nothing_is_copied_into_an_apps_own_folder() {
    let phone = phone();
    let mut tree = Tree::read(&phone).unwrap();
    let here = folder();
    fs::write(here.path().join("save.dat"), "cheat").unwrap();

    let err = copy_to_phone(
        &phone,
        &mut tree,
        &[here.path().join("save.dat")],
        "/sdcard/Android/data/com.game",
        &quiet,
    )
    .unwrap_err();

    assert!(err.contains("Apps keep their own files"), "{err}");
    assert_eq!(phone.file("/sdcard/Android/data/com.game/save.dat"), None);
}

#[test]
fn a_rename_and_a_move_change_the_phone_and_the_list_alike() {
    let phone = phone();
    let mut tree = Tree::read(&phone).unwrap();

    rename(&phone, &mut tree, "/sdcard/notes.txt", "shopping.txt").unwrap();
    new_folder(&phone, &mut tree, "/sdcard", "Old photos").unwrap();
    move_into(
        &phone,
        &mut tree,
        &["/sdcard/DCIM/Camera".into()],
        "/sdcard/Old photos",
    )
    .unwrap();

    assert_eq!(phone.file("/sdcard/notes.txt"), None);
    assert!(phone.file("/sdcard/shopping.txt").is_some());
    assert!(phone.file("/sdcard/Old photos/Camera/IMG_2.jpg").is_some());
    let names: Vec<String> = tree.items("/sdcard").into_iter().map(|i| i.name).collect();
    assert_eq!(names, ["DCIM", "Download", "Old photos", "shopping.txt"]);
}

#[test]
fn a_rename_onto_a_name_already_there_changes_nothing() {
    let phone = phone();
    let mut tree = Tree::read(&phone).unwrap();

    let err = rename(&phone, &mut tree, "/sdcard/notes.txt", "Download").unwrap_err();

    assert!(err.contains("already there"), "{err}");
    assert!(phone.file("/sdcard/notes.txt").is_some());
}

#[test]
fn deleting_takes_the_chosen_files_and_folders_and_nothing_else() {
    let phone = phone();
    let mut tree = Tree::read(&phone).unwrap();

    let gone = delete(
        &phone,
        &mut tree,
        &["/sdcard/DCIM".into(), "/sdcard/notes.txt".into()],
    )
    .unwrap();

    assert_eq!(gone, 2);
    assert_eq!(phone.paths(), ["/sdcard/Download/menu.pdf"]);
    assert!(!tree.has("/sdcard/DCIM"));
}

#[test]
fn a_delete_outside_shared_storage_is_refused_before_anything_goes() {
    let phone = phone();
    let mut tree = Tree::read(&phone).unwrap();

    let err = delete(
        &phone,
        &mut tree,
        &["/sdcard/notes.txt".into(), "/data/local/tmp/x".into()],
    )
    .unwrap_err();

    assert!(err.contains("Only the phone's own storage"), "{err}");
    assert!(phone.file("/sdcard/notes.txt").is_some());
}
