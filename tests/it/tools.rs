//! The Tools page's jobs on a backup and its phone: Free up space deletes from the phone only
//! what the backup holds whole.

use crate::common::{FakePhone, ID_FILE, back_up, folder, put};
use phone_backup::backup::update_sums;
use phone_backup::job::Cancel;
use phone_backup::password::{Scope, forget, protect, set_password};
use phone_backup::restore::backup_files;
use phone_backup::tools::{
    CHECK_STOPPED, NO_CHECKSUMS, OnPhone, chosen_on_phone, delete_from_phone, duplicates,
    heic_to_jpg, match_on_phone,
};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// A backed-up phone with three photos, its backup folder, and every file of that backup, as Free up space is
/// given them.
fn backed_up(dest: &Path) -> (FakePhone, PathBuf, Vec<OnPhone>) {
    backed_up_photos(dest, &["a", "b", "c"])
}

/// [`backed_up`] with a photo for each of `names`.
fn backed_up_photos(dest: &Path, names: &[&str]) -> (FakePhone, PathBuf, Vec<OnPhone>) {
    let phone = FakePhone::new();
    for name in names {
        phone.put(&format!("/sdcard/DCIM/{name}.jpg"), format!("photo {name}"));
    }
    let root = back_up(&phone, dest);
    let chosen: HashSet<PathBuf> = backup_files(&root, None)
        .unwrap()
        .into_iter()
        .map(|f| f.0)
        .collect();
    let wanted = chosen_on_phone(&root, &chosen).unwrap();
    (phone, root, wanted)
}

#[test]
fn free_up_space_deletes_only_files_whose_checksum_matches() {
    let dest = folder();
    let (phone, root, wanted) = backed_up(dest.path());
    // Same size, other contents.
    phone.put("/sdcard/DCIM/c.jpg", "photo C");

    let (matched, left) = match_on_phone(&phone, &root, &wanted).unwrap();
    let said = delete_from_phone(&phone, &root, &matched).unwrap();

    assert_eq!((matched.len(), left), (2, 1));
    assert!(said.starts_with("Deleted 2 files from the phone"), "{said}");
    assert_eq!(phone.paths(), ["/sdcard/DCIM/c.jpg"]);
    // Phone Backup's ID file is not a backed-up file, so it stays.
    assert!(phone.file(ID_FILE).is_some());
}

#[test]
fn free_up_space_leaves_file_transfer_card_files_on_the_phone() {
    let dest = folder();
    let root = dest.path();
    put(
        root,
        &[("storage_SD card/CardDocs/_CON.txt", "card console file")],
    );
    fs::write(
        root.join("card-names.txt"),
        "storage_SD card/CardDocs/_CON.txt\tstorage_SD card/CardDocs/CON.txt\n",
    )
    .unwrap();
    let saved = [root.join("storage_SD card/CardDocs/_CON.txt")];
    update_sums(root, &[], &saved, &|_| {}).unwrap();
    let chosen: HashSet<PathBuf> = backup_files(root, None)
        .unwrap()
        .into_iter()
        .map(|f| f.0)
        .collect();
    let phone = FakePhone::new();
    phone.put("/storage/1234-ABCD/CardDocs/CON.txt", "card console file");

    let wanted = chosen_on_phone(root, &chosen).unwrap();
    let (matched, left) = match_on_phone(&phone, root, &wanted).unwrap();

    assert_eq!(matched.len(), 0);
    assert_eq!(left, 1);
    assert_eq!(
        phone.file("/storage/1234-ABCD/CardDocs/CON.txt").as_deref(),
        Some(&b"card console file"[..])
    );
}

#[test]
fn free_up_space_reads_a_sealed_copy_once_to_check_it_and_again_before_deleting() {
    let dest = folder();
    let phone = FakePhone::new();
    for name in ["a", "b"] {
        phone.put(&format!("/sdcard/DCIM/{name}.jpg"), format!("photo {name}"));
    }
    let root = back_up(&phone, dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &|_| {}).unwrap();
    let chosen: HashSet<PathBuf> = backup_files(&root, None)
        .unwrap()
        .into_iter()
        .map(|f| f.0)
        .collect();
    let wanted = chosen_on_phone(&root, &chosen).unwrap();
    // The sealed copy of b is damaged after it was chosen, keeping its size.
    let b = &wanted.iter().find(|w| w.0.ends_with("b.jpg")).unwrap().3;
    let mut bytes = std::fs::read(b).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    std::fs::write(b, bytes).unwrap();

    let (matched, left) = match_on_phone(&phone, &root, &wanted).unwrap();
    let said = delete_from_phone(&phone, &root, &matched).unwrap();

    forget(&root);
    assert_eq!((matched.len(), left), (2, 0));
    assert!(said.starts_with("Deleted 1 file from the phone"), "{said}");
    assert!(
        said.contains("1 file stayed on the phone because its copy in the backup changed"),
        "{said}"
    );
    assert_eq!(phone.paths(), ["/sdcard/DCIM/b.jpg"]);
}

#[test]
fn free_up_space_leaves_a_file_whose_sealed_copy_is_not_the_one_listed() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo a");
    let root = back_up(&phone, dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &|_| {}).unwrap();
    let chosen: HashSet<PathBuf> = backup_files(&root, None)
        .unwrap()
        .into_iter()
        .map(|f| f.0)
        .collect();
    // Sealed again with the same password: the same photo inside, other sealed bytes.
    let photo = phone_backup::store::plain_path(chosen.iter().next().unwrap());
    phone_backup::store::write_file(&root, &photo, b"photo a").unwrap();

    let wanted = chosen_on_phone(&root, &chosen).unwrap();
    let (matched, left) = match_on_phone(&phone, &root, &wanted).unwrap();

    forget(&root);
    assert_eq!((matched.len(), left), (0, 1));
}

#[test]
fn free_up_space_says_to_restart_when_the_gallery_scan_fails() {
    let dest = folder();
    let (phone, root, wanted) = backed_up(dest.path());
    phone.cut_answers("content call");

    let (matched, _) = match_on_phone(&phone, &root, &wanted).unwrap();
    let said = delete_from_phone(&phone, &root, &matched).unwrap();

    assert!(said.starts_with("Deleted 3 files from the phone"), "{said}");
    assert!(
        said.ends_with("Restart the phone so the Gallery stops showing the deleted files."),
        "{said}"
    );
}

#[test]
fn free_up_space_keeps_a_file_changed_on_the_phone_after_the_check() {
    let dest = folder();
    let (phone, root, wanted) = backed_up(dest.path());
    let (matched, _) = match_on_phone(&phone, &root, &wanted).unwrap();
    phone.put("/sdcard/DCIM/b.jpg", "photo b, edited on the phone");

    let said = delete_from_phone(&phone, &root, &matched).unwrap();

    assert!(said.starts_with("Deleted 2 files from the phone"), "{said}");
    assert!(said.contains("1 file stayed on the phone because it changed there"));
    assert_eq!(
        phone.file("/sdcard/DCIM/b.jpg").as_deref(),
        Some(&b"photo b, edited on the phone"[..])
    );
}

#[test]
fn free_up_space_stopped_while_checking_deletes_nothing() {
    let dest = folder();
    let (phone, root, wanted) = backed_up(dest.path());
    let cancel = Cancel::new();
    let _tool = cancel.enter();
    phone.stop_after_line("stat", &cancel);

    let e = match_on_phone(&phone, &root, &wanted).unwrap_err();

    assert_eq!(e, CHECK_STOPPED);
    assert_eq!(phone.paths().len(), 3, "the three photos stay");
}

#[test]
fn free_up_space_stopped_midway_says_what_it_deleted_and_what_is_left() {
    let dest = folder();
    let names: Vec<String> = (0..40).map(|i| format!("photo {i:02}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (phone, root, wanted) = backed_up_photos(dest.path(), &names);
    let (matched, _) = match_on_phone(&phone, &root, &wanted).unwrap();
    let cancel = Cancel::new();
    let _tool = cancel.enter();
    // Stop is pressed while the phone runs the first line of deletes.
    phone.stop_after_line("DEL:", &cancel);

    let said = delete_from_phone(&phone, &root, &matched).unwrap();

    let left = phone.paths().len();
    let deleted = names.len() - left;
    assert!(deleted > 0 && left > 0, "{deleted} deleted, {left} left");
    assert!(
        said.starts_with(&format!(
            "You stopped deleting. Deleted {deleted} files from the phone"
        )),
        "{said}"
    );
    assert!(
        said.contains(&format!(
            "{left} files stayed on the phone because they had not been reached."
        )),
        "{said}"
    );
    let deletes = phone.shell_lines();
    assert_eq!(
        deletes.iter().filter(|l| l.contains("DEL:")).count(),
        1,
        "no delete line starts after Stop"
    );
}

#[test]
fn free_up_space_on_an_unplugged_phone_deletes_nothing() {
    let dest = folder();
    let (phone, root, wanted) = backed_up(dest.path());
    phone.unplug();

    let e = match_on_phone(&phone, &root, &wanted).unwrap_err();

    assert!(e.starts_with("The phone was disconnected"), "{e}");
    assert_eq!(phone.paths().len(), 3);
}

#[test]
fn free_up_space_on_a_phone_without_checksums_deletes_nothing() {
    let dest = folder();
    let (phone, root, wanted) = backed_up(dest.path());
    phone.drop_sha256sum();

    let e = match_on_phone(&phone, &root, &wanted).unwrap_err();

    assert_eq!(e, NO_CHECKSUMS);
    assert_eq!(phone.paths().len(), 3);
}

#[test]
fn free_up_space_keeps_a_file_changed_on_the_phone() {
    let dest = folder();
    let (phone, root, wanted) = backed_up(dest.path());
    let (matched, _) = match_on_phone(&phone, &root, &wanted).unwrap();
    phone.save_when_moved("/sdcard/DCIM/b.jpg", "photo b, saved again by another app");

    let said = delete_from_phone(&phone, &root, &matched).unwrap();

    assert!(said.starts_with("Deleted 3 files from the phone"), "{said}");
    assert_eq!(phone.paths(), ["/sdcard/DCIM/b.jpg"]);
    assert_eq!(
        phone.file("/sdcard/DCIM/b.jpg").as_deref(),
        Some(&b"photo b, saved again by another app"[..])
    );
}

#[test]
fn free_up_space_names_a_changed_file_kept_under_another_name() {
    let dest = folder();
    let (phone, root, wanted) = backed_up(dest.path());
    let (matched, _) = match_on_phone(&phone, &root, &wanted).unwrap();
    phone.put("/sdcard/DCIM/b.jpg", "photo b, edited on the phone");
    phone.save_when_moved("/sdcard/DCIM/b.jpg", "photo b, saved again by another app");

    let said = delete_from_phone(&phone, &root, &matched).unwrap();

    assert!(said.starts_with("Deleted 2 files from the phone"), "{said}");
    assert!(
        said.contains(
            "stayed on the phone under another name, for example /sdcard/DCIM/.phone-backup-del-"
        ),
        "{said}"
    );
    let kept: Vec<String> = phone
        .paths()
        .into_iter()
        .filter(|p| p.contains(".phone-backup-del-"))
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        phone.file(&kept[0]).as_deref(),
        Some(&b"photo b, edited on the phone"[..])
    );
}

/// Chooses and deletes three backed-up photos, after `upset` made something go wrong for the
/// phone. Then checks that every photo the phone lost is whole in the backup, and that one saved
/// on the phone meanwhile, `saved` (path, contents), is still there. Returns whether all went well.
fn free_up_upset(upset: impl Fn(&FakePhone), saved: Option<(&str, &str)>, at: &str) -> bool {
    let dest = folder();
    let (phone, root, wanted) = backed_up(dest.path());
    let shown = phone.paths();
    upset(&phone);

    let said = match_on_phone(&phone, &root, &wanted)
        .and_then(|(matched, _)| delete_from_phone(&phone, &root, &matched));

    // What the phone holds, also under the private name a file has while it is checked.
    let on_phone: Vec<Vec<u8>> = phone.paths().iter().filter_map(|p| phone.file(p)).collect();
    for path in shown {
        let name = path.rsplit('/').next().unwrap();
        let kept = std::fs::read(root.join("files/DCIM").join(name)).unwrap();
        let photo = format!("photo {}", name.trim_end_matches(".jpg")).into_bytes();
        assert_eq!(kept, photo, "{at}: the backup's copy of {name} changed");
        if said.is_ok() && saved.is_none_or(|(p, _)| p != path) {
            assert!(
                !on_phone.contains(&photo),
                "{at}: {name} is still on the phone"
            );
        }
    }
    if let Some((path, text)) = saved {
        assert!(
            on_phone.iter().any(|b| b == text.as_bytes()),
            "{at}: {path}, saved by another app, is gone: {said:?}"
        );
    }
    said.is_ok()
}

#[test]
fn free_up_space_unplugged_at_any_shell_line_deletes_only_what_is_backed_up() {
    let lines = (0..)
        .find(|&n| free_up_upset(|p| p.unplug_after_lines(n), None, &format!("line {n}")))
        .unwrap();

    assert!(lines >= 4, "only {lines} lines were cut");
}

#[test]
fn free_up_space_on_a_phone_that_switches_off_mid_delete_loses_no_photo() {
    let commands = (0..)
        .find(|&n| {
            let off = |p: &FakePhone| p.switch_off_after_delete_commands(n);
            free_up_upset(off, None, &format!("command {n}"))
        })
        .unwrap();

    // Three commands for each of the three photos.
    assert_eq!(commands, 9);
}

#[test]
fn free_up_space_never_deletes_a_photo_changed_before_any_shell_line() {
    // As long as the photo it replaces, so only its contents tell them apart.
    let (path, text) = ("/sdcard/DCIM/b.jpg", "PHOTO b");
    let dest = folder();
    let (phone, root, wanted) = backed_up(dest.path());
    let before = phone.shell_lines().len();
    let (matched, _) = match_on_phone(&phone, &root, &wanted).unwrap();
    delete_from_phone(&phone, &root, &matched).unwrap();
    let lines = phone.shell_lines().len() - before;
    assert!(lines >= 4, "only {lines} lines");

    for n in 0..lines {
        let edit = |p: &FakePhone| p.save_after_lines(n, path, text);
        assert!(free_up_upset(
            edit,
            Some((path, text)),
            &format!("line {n}")
        ));
    }
}

/// A backup of one photo with a sealed copy too short to be one beside it, so its size cannot
/// be read.
fn with_an_unreadable_copy(dest: &Path) -> PathBuf {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let root = back_up(&phone, dest);
    put(&root, &[("files/DCIM/b.heic.pbenc", "x")]);
    root
}

#[test]
fn duplicates_say_what_they_could_not_read() {
    let dest = folder();
    let root = with_an_unreadable_copy(dest.path());

    let (groups, unread) = duplicates(&root, &|_| {}).unwrap();

    assert!(groups.is_empty());
    assert_eq!(
        unread.as_deref(),
        Some("1 file or folder in the backup could not be read, so what it holds is left out.")
    );
}

#[test]
fn duplicates_stopped_midway_change_nothing() {
    let dest = folder();
    let phone = FakePhone::new();
    for name in ["a", "b", "c", "d"] {
        phone.put(&format!("/sdcard/DCIM/{name}.jpg"), "same photo");
    }
    let root = back_up(&phone, dest.path());
    let before = backup_files(&root, None).unwrap();
    let cancel = Cancel::new();
    let _tool = cancel.enter();

    // Stop is pressed when the search first says how far it is.
    let e = duplicates(&root, &|_| cancel.stop()).unwrap_err();

    assert_eq!(e, "You stopped the search. Nothing was changed.");
    assert_eq!(backup_files(&root, None).unwrap(), before);
}

#[test]
fn heic_to_jpg_stopped_midway_keeps_what_it_saved() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/first.heic", TWO_COLORS);
    phone.put("/sdcard/DCIM/second.heic", TWO_COLORS);
    let root = back_up(&phone, dest.path());
    let cancel = Cancel::new();
    let _tool = cancel.enter();

    // Stop is pressed while the first photo is converted.
    let said = heic_to_jpg(&root, &|_| cancel.stop()).unwrap();

    assert_eq!(
        said,
        "You stopped converting. Saved 1 file as JPG in the backup's jpg folder."
    );
    let jpg = root.join("jpg/files/DCIM");
    let made: Vec<_> = std::fs::read_dir(&jpg).unwrap().flatten().collect();
    assert_eq!(made.len(), 1, "{made:?}");
}

#[test]
fn heic_to_jpg_says_what_it_could_not_read() {
    let dest = folder();
    let root = with_an_unreadable_copy(dest.path());

    let said = heic_to_jpg(&root, &|_| {}).unwrap();

    assert_eq!(
        said,
        "This backup has no HEIC photos. 1 file or folder in the backup could not be read, so what it holds is left out."
    );
}

/// A HEIC photo whose picture data breaks off partway down: the decoder fails on one row of it
/// while other rows are being decoded at the same time.
const DAMAGED_ROWS: &[u8] = include_bytes!("data/damaged-rows.heic");

#[test]
fn a_photo_damaged_partway_down_is_counted_as_unreadable_and_the_rest_converted() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/damaged.heic", DAMAGED_ROWS);
    phone.put("/sdcard/DCIM/two-colors.heic", TWO_COLORS);
    let root = back_up(&phone, dest.path());

    // Run apart, so a decoder that never comes back fails this test instead of hanging it.
    let (tx, rx) = std::sync::mpsc::channel();
    let at = root.clone();
    std::thread::spawn(move || tx.send(heic_to_jpg(&at, &|_| {})));
    let said = rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("the conversion did not finish")
        .unwrap();

    assert_eq!(
        said,
        "Saved 1 file as JPG in the backup's jpg folder. 1 file could not be read, for example damaged.heic. This converter reads 8-bit HEIC photos only."
    );
    assert!(root.join("jpg/files/DCIM/two-colors.jpg").exists());
}

/// A 32 by 16 photo, red on the left and blue on the right, taken 2025:07:04 10:30:00 by its
/// Exif. Made with libheif, as a phone's camera makes one.
const TWO_COLORS: &[u8] = include_bytes!("data/two-colors.heic");

#[test]
fn heic_to_jpg_saves_a_matching_jpg_and_keeps_the_photos_date() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/two-colors.heic", TWO_COLORS);
    let root = back_up(&phone, dest.path());

    let said = heic_to_jpg(&root, &|_| {}).unwrap();

    assert_eq!(said, "Saved 1 file as JPG in the backup's jpg folder.");
    let jpg = std::fs::read(root.join("jpg/files/DCIM/two-colors.jpg")).unwrap();
    let picture = image::load_from_memory_with_format(&jpg, image::ImageFormat::Jpeg)
        .unwrap()
        .to_rgb8();
    assert_eq!(picture.dimensions(), (32, 16));
    // JPG is lossy, so each side is checked as near its color, not equal to it.
    let near = |at: (u32, u32), want: [u8; 3]| {
        let got = picture.get_pixel(at.0, at.1).0;
        assert!(
            got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 24),
            "{at:?}: {got:?}, wanted about {want:?}"
        );
    };
    near((3, 8), [220, 30, 30]);
    near((28, 8), [30, 60, 220]);
    // The photo's date goes along in the JPG's Exif.
    let exif = jpg
        .windows(6)
        .position(|w| w == b"Exif\0\0")
        .expect("the JPG has no Exif");
    assert!(
        jpg[exif..].windows(19).any(|w| w == b"2025:07:04 10:30:00"),
        "the JPG's Exif lost the photo's date"
    );

    // A second run finds the JPG already there and leaves it.
    let again = heic_to_jpg(&root, &|_| {}).unwrap();

    assert_eq!(
        again,
        "Saved 0 files as JPG in the backup's jpg folder. 1 file was converted before."
    );
    assert_eq!(
        std::fs::read(root.join("jpg/files/DCIM/two-colors.jpg")).unwrap(),
        jpg
    );
}
