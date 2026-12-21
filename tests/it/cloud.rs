//! Cloud copies of a backup made from a phone: sending it, sending only what changed, getting it
//! back, and never losing a file on the way, against a fake cloud kept in memory.

use crate::common::{FakeCloud, FakePhone, TIME, back_up, files_only, folder};
use phone_backup::backup::{adb_backup, verify};
use phone_backup::cloud::{
    CloudError, Kind, Parts, Vault, check_cloud, download_backup, release_sent, send_backup,
};
use phone_backup::library::prune;
use phone_backup::password::{Scope, forget, set_password};
use std::fs;
use std::path::Path;

fn phone() -> FakePhone {
    let phone = FakePhone::new();
    phone.put_at("/sdcard/DCIM/Camera/a.jpg", "photo a", TIME);
    phone.put_at("/sdcard/Documents/notes.txt", "notes", TIME);
    phone
}

fn send(cloud: &FakeCloud, root: &Path) -> phone_backup::cloud::Sent {
    send_backup(cloud, root, &Vault::in_memory(), &|_| {}).expect("a send")
}

fn name(root: &Path) -> String {
    root.file_name().unwrap().to_string_lossy().into_owned()
}

#[test]
fn every_cloud_has_a_folder_of_its_own() {
    for kind in Kind::ALL {
        assert!(kind.folder().ends_with("Phone Backup"), "{}", kind.name());
    }
}

#[test]
fn a_sent_backup_comes_back_whole_and_passes_its_own_checksums() {
    let phone = phone();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    let cloud = FakeCloud::new();

    let sent = send(&cloud, &root);
    let away = folder();
    let back = away.path().join(name(&root));
    download_backup(&cloud, &name(&root), &back, &Parts::default(), &|_| {}).unwrap();

    assert!(sent.files >= 3, "{sent:?}");
    assert_eq!(
        fs::read_to_string(back.join("files/DCIM/Camera/a.jpg")).unwrap(),
        "photo a"
    );
    assert!(verify(&back, &|_| {}).is_ok());
    assert!(
        check_cloud(&cloud, &name(&root), &root, false, &|_| {})
            .unwrap()
            .changed
            .is_empty()
    );
}

#[test]
fn the_next_send_carries_only_the_new_photo_and_moves_the_replaced_file_into_history() {
    let phone = phone();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    let cloud = FakeCloud::new();
    send(&cloud, &root);
    phone.put_at("/sdcard/DCIM/Camera/b.jpg", "photo b", TIME + 60);
    phone.put_at("/sdcard/Documents/notes.txt", "notes, edited", TIME + 60);
    adb_backup(&phone, "Pixel", dest.path(), files_only(), &|_| {}).unwrap();

    let sent = send(&cloud, &root);

    let top = name(&root);
    assert_eq!(sent.moved, 1, "{sent:?}");
    assert_eq!(
        cloud
            .file(&format!("{top}/files/Documents/notes.txt"))
            .unwrap(),
        b"notes, edited"
    );
    let old = cloud
        .names()
        .into_iter()
        .find(|n| n.contains("/history/") && n.ends_with("files/Documents/notes.txt"))
        .expect("the old copy is in history in the cloud");
    assert_eq!(cloud.file(&old).unwrap(), b"notes");
    assert!(
        cloud
            .file(&format!("{top}/files/DCIM/Camera/b.jpg"))
            .is_some()
    );
    assert_eq!(
        send(&cloud, &root).files,
        0,
        "a third send has nothing to do"
    );
}

#[test]
fn a_send_cut_off_carries_on_and_sends_nothing_twice() {
    let phone = phone();
    for n in 0..6 {
        phone.put_at(&format!("/sdcard/DCIM/{n}.jpg"), format!("photo {n}"), TIME);
    }
    let dest = folder();
    let root = back_up(&phone, dest.path());
    let cloud = FakeCloud::new();
    // The lock, the first record and three files go up; then the connection drops.
    cloud.drop_after(5);

    assert!(send_backup(&cloud, &root, &Vault::in_memory(), &|_| {}).is_err());
    let before = cloud.names().len();
    cloud.reconnect();
    let rest = send(&cloud, &root);

    let total = rest.files + rest.same;
    assert!(rest.same >= 3 && rest.files > 0, "{rest:?}");
    assert!(before > 3);
    assert_eq!(
        check_cloud(&cloud, &name(&root), &root, true, &|_| {})
            .unwrap()
            .checked,
        total
    );
}

#[test]
fn a_full_cloud_stops_the_send_before_anything_goes_up() {
    let phone = phone();
    phone.put_at("/sdcard/DCIM/big.mp4", "v".repeat(5000), TIME);
    let dest = folder();
    let root = back_up(&phone, dest.path());
    let cloud = FakeCloud::with_room(1000);

    let e = send_backup(&cloud, &root, &Vault::in_memory(), &|_| {}).unwrap_err();

    assert!(matches!(e, CloudError::Full { .. }), "{e:?}");
    assert!(e.to_string().contains("Nothing already there was harmed"));
    assert!(!cloud.names().iter().any(|n| n.contains("/files/")));
}

#[test]
fn a_locked_backup_puts_no_plain_byte_of_a_phone_file_in_the_cloud() {
    let phone = FakePhone::new();
    phone.put_at("/sdcard/DCIM/secret.jpg", "SECRET-PHOTO-CONTENTS", TIME);
    let dest = folder();
    let root = back_up(&phone, dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    phone_backup::password::protect(&root, &|_| {}).unwrap();
    let cloud = FakeCloud::new();

    send(&cloud, &root);

    let all = String::from_utf8_lossy(&cloud.all_bytes()).into_owned();
    assert!(!all.contains("SECRET-PHOTO-CONTENTS"));
    assert!(cloud.file(&format!("{}/cloud.sig", name(&root))).is_some());
    forget(&root);
    assert_eq!(
        send_backup(&cloud, &root, &Vault::in_memory(), &|_| {}).unwrap_err(),
        CloudError::Locked
    );
}

#[test]
fn older_versions_pruned_on_this_computer_go_to_the_clouds_bin_and_nothing_else_does() {
    let phone = phone();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    for n in 1..=3 {
        phone.put_at(
            "/sdcard/Documents/notes.txt",
            format!("notes v{n}"),
            TIME + 60 * n,
        );
        adb_backup(&phone, "Pixel", dest.path(), files_only(), &|_| {}).unwrap();
    }
    let cloud = FakeCloud::new();
    send(&cloud, &root);
    let history_before = cloud
        .names()
        .iter()
        .filter(|n| n.contains("/history/"))
        .count();

    prune(&root, Some(1), None).unwrap();
    let sent = send(&cloud, &root);

    assert!(sent.trashed > 0, "{sent:?}");
    assert!(cloud.binned().iter().all(|n| n.contains("/history/")));
    let history_after = cloud
        .names()
        .iter()
        .filter(|n| n.contains("/history/"))
        .count();
    assert!(history_after < history_before);
    assert!(
        cloud
            .file(&format!("{}/files/DCIM/Camera/a.jpg", name(&root)))
            .is_some()
    );
}

#[test]
fn a_file_changed_in_the_cloud_is_found_and_put_right_by_the_next_send() {
    let phone = phone();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    let cloud = FakeCloud::new();
    send(&cloud, &root);
    let photo = format!("{}/files/DCIM/Camera/a.jpg", name(&root));
    cloud.tamper(&photo, b"not the photo");

    let found = check_cloud(&cloud, &name(&root), &root, false, &|_| {}).unwrap();
    send(&cloud, &root);

    assert_eq!(found.changed, ["files/DCIM/Camera/a.jpg"]);
    assert_eq!(cloud.file(&photo).unwrap(), b"photo a");
}

#[test]
fn straight_to_cloud_keeps_photos_in_the_cloud_alone_and_still_keeps_their_older_versions() {
    let phone = phone();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    let cloud = FakeCloud::new();
    send(&cloud, &root);
    let top = name(&root);

    let released = release_sent(&root, &[&cloud]).unwrap();

    assert_eq!(released.files, 2, "{released:?}");
    assert!(!root.join("files/DCIM/Camera/a.jpg").exists());
    assert!(root.join("checksums.sha256").exists(), "the lists stay");
    let checked = verify(&root, &|_| {}).unwrap();
    assert!(
        checked.contains("2 files kept only in the cloud"),
        "{checked}"
    );

    // The next backup copies nothing the cloud already holds.
    let again = adb_backup(&phone, "Pixel", dest.path(), files_only(), &|_| {}).unwrap();
    assert_eq!(again.copied, 0, "nothing copied again");
    assert!(!root.join("files/DCIM/Camera/a.jpg").exists());

    // A changed file is copied, and the cloud keeps the one it replaced as an older version.
    phone.put_at("/sdcard/Documents/notes.txt", "notes, edited", TIME + 60);
    adb_backup(&phone, "Pixel", dest.path(), files_only(), &|_| {}).unwrap();
    let sent = send(&cloud, &root);
    assert_eq!(sent.moved, 1, "{sent:?}");
    let old = cloud
        .names()
        .into_iter()
        .find(|n| n.contains("/history/") && n.ends_with("files/Documents/notes.txt"))
        .expect("the old copy is in history in the cloud");
    assert_eq!(cloud.file(&old).unwrap(), b"notes");
    assert_eq!(
        cloud
            .file(&format!("{top}/files/Documents/notes.txt"))
            .unwrap(),
        b"notes, edited"
    );
    assert!(cloud.binned().is_empty(), "nothing went to the bin");

    // Downloaded, the backup is whole again.
    let away = folder();
    let back = away.path().join(&top);
    download_backup(&cloud, &top, &back, &Parts::default(), &|_| {}).unwrap();
    assert_eq!(
        fs::read_to_string(back.join("files/DCIM/Camera/a.jpg")).unwrap(),
        "photo a"
    );
    assert!(verify(&back, &|_| {}).is_ok());
}

#[test]
fn nothing_leaves_this_computer_that_the_cloud_does_not_hold_the_same() {
    let phone = phone();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    let cloud = FakeCloud::new();
    send(&cloud, &root);
    let top = name(&root);
    cloud.tamper(&format!("{top}/files/DCIM/Camera/a.jpg"), b"not the photo");
    // The photo changed on this computer after the send: the cloud's copy is older.
    fs::write(root.join("files/Documents/notes.txt"), "newer notes").unwrap();

    let released = release_sent(&root, &[&cloud]).unwrap();

    assert_eq!((released.files, released.kept), (0, 2), "{released:?}");
    assert_eq!(
        fs::read_to_string(root.join("files/DCIM/Camera/a.jpg")).unwrap(),
        "photo a"
    );
    assert_eq!(
        release_sent(&root, &[]).unwrap(),
        phone_backup::cloud::Released::default()
    );
}
