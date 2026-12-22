//! Phone manager: the phone's files listed, copied to this computer and back, renamed, moved,
//! put in new folders and deleted, never outside shared storage; and its apps listed,
//! installed, removed, turned off and saved, never one the phone needs.

use crate::common::{FakePhone, folder};
use phone_backup::manage::{
    Room, Tree, clear_caches, copy_to_pc, copy_to_phone, delete, delete_empty, install, list_apps,
    move_into, move_to_pc, new_folder, rename, save_apk, set_on, uninstall,
};
use std::fs;
use std::path::Path;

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
fn a_video_too_big_for_a_fat32_stick_is_named_and_the_rest_still_copy() {
    let phone = phone();
    phone.put("/sdcard/DCIM/Camera/VID_1.mp4", "long video");
    phone.claim_size("/sdcard/DCIM/Camera/VID_1.mp4", 5_000_000_000);
    let tree = Tree::read(&phone).unwrap();
    let to = folder();
    let _stick = phone_backup::disk::force_fat32(to.path());

    let files = tree.files_of(&["/sdcard/DCIM/Camera".into()]);
    let done = copy_to_pc(&phone, &files, "/sdcard/DCIM", to.path(), &quiet);

    assert_eq!(done.copied, 2, "{:?}", done.failed);
    assert_eq!(done.failed.len(), 1);
    assert!(done.failed[0].contains("VID_1.mp4"), "{:?}", done.failed);
    assert!(done.failed[0].contains("FAT32"), "{:?}", done.failed);
    assert!(!to.path().join("Camera").join("VID_1.mp4").exists());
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

/// A phone with two apps the user installed, one in two pieces, and two of the system's.
fn phone_with_apps() -> FakePhone {
    let phone = FakePhone::new();
    phone.add_app("com.whatsapp", &[("base.apk", "whatsapp")]);
    phone.add_app(
        "org.videolan.vlc",
        &[("base.apk", "vlc"), ("split_config.arm64_v8a.apk", "arm")],
    );
    phone.add_system_app("com.android.systemui");
    phone.add_system_app("com.samsung.android.bixby.agent");
    phone
}

#[test]
fn apps_are_listed_with_the_users_own_first_and_their_sizes() {
    let phone = phone_with_apps();

    let apps = list_apps(&phone).unwrap();

    let listed: Vec<(&str, bool, u64)> = apps
        .iter()
        .map(|a| (a.package.as_str(), a.system, a.size))
        .collect();
    assert_eq!(
        listed,
        [
            ("com.whatsapp", false, 8),
            ("org.videolan.vlc", false, 6),
            ("android", true, 0),
            ("com.android.systemui", true, 0),
            ("com.samsung.android.bixby.agent", true, 0)
        ]
    );
}

#[test]
fn a_system_app_can_be_turned_off_and_on_but_never_one_the_phone_needs() {
    let phone = phone_with_apps();

    set_on(&phone, "com.samsung.android.bixby.agent", false).unwrap();
    let refused = set_on(&phone, "com.android.systemui", false).unwrap_err();

    assert!(refused.contains("keeps the phone working"), "{refused}");
    assert_eq!(phone.apps_off(), ["com.samsung.android.bixby.agent"]);
    assert!(list_apps(&phone).unwrap().iter().any(|a| a.off));
    set_on(&phone, "com.samsung.android.bixby.agent", true).unwrap();
    assert!(phone.apps_off().is_empty());
}

#[test]
fn the_keyboard_and_texting_app_in_use_are_never_turned_off_or_removed() {
    let phone = phone_with_apps();
    phone.add_app("com.textra", &[("base.apk", "texts")]);
    phone.uses(&[
        "com.touchtype.swiftkey/com.touchtype.KeyboardService",
        "com.textra",
    ]);

    let refused = uninstall(&phone, "com.textra", false).unwrap_err();
    let off = set_on(&phone, "com.textra", false).unwrap_err();

    assert!(refused.contains("keeps the phone working"), "{refused}");
    assert!(off.contains("keeps the phone working"), "{off}");
    assert!(phone.has_app("com.textra"));
    let apps = list_apps(&phone).unwrap();
    let textra = apps.iter().find(|a| a.package == "com.textra").unwrap();
    assert!(textra.needed);
    assert!(apps.iter().any(|a| !a.needed));
}

#[test]
fn an_app_is_removed_and_one_not_there_says_the_phone_refused() {
    let phone = phone_with_apps();

    uninstall(&phone, "com.whatsapp", true).unwrap();
    let err = uninstall(&phone, "com.whatsapp", false).unwrap_err();

    assert!(!phone.has_app("com.whatsapp"));
    assert!(err.contains("did not remove"), "{err}");
}

#[test]
fn an_apps_installers_are_saved_to_this_computer_never_over_a_file() {
    let phone = phone_with_apps();
    let to = folder();
    fs::write(to.path().join("com.whatsapp.apk"), "an older copy").unwrap();

    let one = save_apk(&phone, "com.whatsapp", to.path()).unwrap();
    let set = save_apk(&phone, "org.videolan.vlc", to.path()).unwrap();

    assert_eq!(one, to.path().join("com.whatsapp (2).apk"));
    assert_eq!(fs::read(&one).unwrap(), b"whatsapp");
    assert_eq!(
        fs::read(set.join("split_config.arm64_v8a.apk")).unwrap(),
        b"arm"
    );
}

#[test]
fn a_folder_of_split_installers_installs_as_one_app() {
    let phone = phone_with_apps();
    let here = folder();
    let set = here.path().join("Maps");
    fs::create_dir(&set).unwrap();
    fs::write(set.join("base.apk"), "maps").unwrap();
    fs::write(set.join("split_config.en.apk"), "en").unwrap();
    fs::write(set.join("readme.txt"), "not an app").unwrap();

    let said = install(&phone, &set, &quiet).unwrap();

    assert_eq!(said, "Installed Maps.");
    assert_eq!(
        phone.installed(),
        [vec![
            "base.apk".to_string(),
            "split_config.en.apk".to_string()
        ]]
    );
}

/// An `.xapk` as app stores give them: the app's installers and a game's extra data.
fn game_bundle(at: &Path) {
    let mut zip = zip::ZipWriter::new(fs::File::create(at).unwrap());
    let plain = zip::write::SimpleFileOptions::default();
    for (name, body) in [
        ("com.game.apk", "base"),
        ("config.arm64_v8a.apk", "split"),
        ("manifest.json", "{}"),
        ("Android/obb/com.game/main.7.com.game.obb", "levels"),
    ] {
        zip.start_file(name, plain).unwrap();
        std::io::Write::write_all(&mut zip, body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn a_bundle_installs_its_app_then_puts_its_game_data_in_the_games_folder() {
    let phone = phone_with_apps();
    let here = folder();
    let bundle = here.path().join("Game.xapk");
    game_bundle(&bundle);

    let said = install(&phone, &bundle, &quiet).unwrap();

    assert_eq!(said, "Installed Game.xapk.");
    assert_eq!(
        phone.installed(),
        [vec![
            "com.game.apk".to_string(),
            "config.arm64_v8a.apk".to_string()
        ]]
    );
    assert_eq!(
        phone
            .file("/sdcard/Android/obb/com.game/main.7.com.game.obb")
            .as_deref(),
        Some(&b"levels"[..])
    );
}

#[test]
fn a_file_that_is_not_an_installer_is_refused_before_the_phone_is_asked() {
    let phone = phone_with_apps();
    let here = folder();
    fs::write(here.path().join("photo.jpg"), "jpeg").unwrap();

    let err = install(&phone, &here.path().join("photo.jpg"), &quiet).unwrap_err();

    assert!(err.contains("is not an app installer"), "{err}");
    assert!(phone.installed().is_empty());
}

#[test]
fn the_phone_page_shows_what_fills_the_phone() {
    let phone = phone();
    phone.put("/sdcard/DCIM/Camera/VID_1.mp4", "a long video");
    phone.apps_take(500, 40, 5);
    phone.set_free(1_024_000);
    let tree = Tree::read(&phone).unwrap();

    let filled = Room::read(&phone, &tree).filled(&tree, "/sdcard");

    assert_eq!(filled.total.map(|(_, free)| free), Some(1_024_000));
    assert_eq!(
        filled.shares,
        [
            ("Photos", 17),
            ("Videos", 12),
            ("Documents", 14),
            ("Apps and their data", 545)
        ]
    );
}

#[test]
fn a_big_file_leaves_the_phone_only_once_its_copy_here_is_whole() {
    let phone = phone();
    phone.put("/sdcard/DCIM/Camera/VID_1.mp4", "a long video");
    let mut tree = Tree::read(&phone).unwrap();
    let to = folder();
    let big = tree.biggest_files("/sdcard", 2);

    let said = move_to_pc(&phone, &mut tree, &big, to.path(), &quiet).unwrap();

    assert_eq!(
        fs::read(to.path().join("VID_1.mp4")).unwrap(),
        b"a long video"
    );
    assert_eq!(phone.file("/sdcard/DCIM/Camera/VID_1.mp4"), None);
    assert!(!tree.has("/sdcard/DCIM/Camera/VID_1.mp4"));
    assert!(phone.file("/sdcard/DCIM/Camera/IMG_2.jpg").is_some());
    assert!(
        said.contains("Copied 2 files") && said.contains("Deleted 2 files"),
        "{said}"
    );
}

#[test]
fn a_file_that_did_not_copy_stays_on_the_phone() {
    let phone = phone();
    phone.break_pull("/sdcard/DCIM/Camera/IMG_1.jpg");
    let mut tree = Tree::read(&phone).unwrap();
    let to = folder();
    let files = tree.files_of(&["/sdcard/DCIM/Camera".into()]);

    let said = move_to_pc(&phone, &mut tree, &files, to.path(), &quiet).unwrap();

    assert!(phone.file("/sdcard/DCIM/Camera/IMG_1.jpg").is_some());
    assert_eq!(phone.file("/sdcard/DCIM/Camera/IMG_2.jpg"), None);
    assert!(said.contains("did not copy"), "{said}");
}

#[test]
fn a_phone_that_cannot_make_checksums_keeps_its_big_files() {
    let phone = phone();
    phone.drop_sha256sum();
    let mut tree = Tree::read(&phone).unwrap();
    let to = folder();
    let big = tree.biggest_files("/sdcard", 1);

    let refused = move_to_pc(&phone, &mut tree, &big, to.path(), &quiet);

    assert!(refused.unwrap_err().contains("cannot make checksums"));
    assert_eq!(phone.paths().len(), 4);
}

#[test]
fn empty_folders_go_and_one_that_got_a_file_meanwhile_stays() {
    let phone = phone();
    let mut tree = Tree::read(&phone).unwrap();
    for name in ["Old trips", "Scans"] {
        new_folder(&phone, &mut tree, "/sdcard", name).unwrap();
    }
    new_folder(&phone, &mut tree, "/sdcard/Old trips", "2019").unwrap();
    let mut tree = Tree::read(&phone).unwrap();
    let empty = tree.empty_folders();
    assert_eq!(empty, ["/sdcard/Old trips", "/sdcard/Scans"]);
    phone.put("/sdcard/Scans/new.pdf", "scan");

    let said = delete_empty(&phone, &mut tree, &empty).unwrap_err();

    assert!(said.contains("/sdcard/Scans"), "{said}");
    assert!(!phone.folders().iter().any(|f| f.contains("Old trips")));
    assert!(phone.file("/sdcard/Scans/new.pdf").is_some());
}

#[test]
fn clearing_a_cache_deletes_its_files_and_nothing_beside_it() {
    let phone = phone();
    phone.put("/sdcard/Android/data/com.maps/cache/tile.bin", "tile");
    phone.put("/sdcard/Android/data/com.maps/files/city.map", "city");
    let mut tree = Tree::read(&phone).unwrap();
    let caches: Vec<String> = tree.caches().into_iter().map(|c| c.path).collect();
    phone.put("/sdcard/Android/data/com.maps/cache/new.bin", "just made");

    let freed = clear_caches(&phone, &mut tree, &caches).unwrap();

    assert_eq!(freed, (1, 4));
    assert!(tree.caches().is_empty());
    assert!(
        phone
            .file("/sdcard/Android/data/com.maps/files/city.map")
            .is_some()
    );
    assert!(
        phone
            .file("/sdcard/Android/data/com.maps/cache/new.bin")
            .is_some()
    );
}
