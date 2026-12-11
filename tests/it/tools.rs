//! The Tools page's jobs on a backup and its phone: Free up space deletes from the phone only
//! what the backup holds whole.

use crate::common::{FakePhone, ID_FILE, back_up, folder, put};
use phone_backup::restore::backup_files;
use phone_backup::tools::{
    NO_CHECKSUMS, OnPhone, chosen_on_phone, delete_from_phone, duplicates, heic_to_jpg,
    match_on_phone,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// A backed-up phone with three photos, its backup folder, and every file of that backup, as Free up space is
/// given them.
fn backed_up(dest: &Path) -> (FakePhone, PathBuf, Vec<OnPhone>) {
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
fn heic_to_jpg_says_what_it_could_not_read() {
    let dest = folder();
    let root = with_an_unreadable_copy(dest.path());

    let said = heic_to_jpg(&root, &|_| {}).unwrap();

    assert_eq!(
        said,
        "This backup has no HEIC photos. 1 file or folder in the backup could not be read, so what it holds is left out."
    );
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
