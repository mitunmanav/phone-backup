//! The photo gallery on whole backups: plain, with a password, and as an earlier version.

use crate::common::{folder, put};
use phone_backup::gallery::{gallery, on_this_day};
use phone_backup::job::JobError;
use phone_backup::{password, store};
use std::fs;
use std::path::Path;

fn names(root: &Path) -> Vec<String> {
    let found = gallery(root, None, &|_| {}).unwrap();
    found
        .photos
        .iter()
        .map(|p| {
            store::plain_path(&p.path)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

#[test]
fn photos_and_videos_come_by_month_newest_first() {
    let root = folder();
    put(
        root.path(),
        &[
            ("files/DCIM/Camera/IMG_20240817_153012.jpg", "a"),
            ("files/DCIM/Camera/VID_20240818_100000.mp4", "b"),
            ("files/Pictures/IMG-20231224-WA0001.jpg", "c"),
            ("files/DCIM/.thumbnails/IMG_20240101_000000.jpg", "hidden"),
            ("files/Documents/2024-08-17 notes.txt", "not a photo"),
        ],
    );

    let found = gallery(root.path(), None, &|_| {}).unwrap();

    assert_eq!(
        names(root.path()),
        [
            "VID_20240818_100000.mp4",
            "IMG_20240817_153012.jpg",
            "IMG-20231224-WA0001.jpg"
        ]
    );
    let months: Vec<_> = found
        .months()
        .into_iter()
        .map(|m| (m.of, m.photos))
        .collect();
    assert_eq!(months, [(Some((2024, 8)), 0..2), (Some((2023, 12)), 2..3)]);
    assert!(found.photos[0].video && !found.photos[1].video);
    assert!(found.photos.iter().all(|p| p.sure));
}

#[test]
fn a_backup_with_a_password_shows_its_photos_and_writes_nothing() {
    let root = folder();
    let root = root.path();
    fs::create_dir_all(root.join("files/DCIM")).unwrap();
    password::set_password(root, "pw", password::Scope::All).unwrap();
    let photo = root.join("files/DCIM/IMG_20200229_120000.jpg");
    store::write_file(root, &photo, b"photo").unwrap();
    let before = phone_backup::disk::walk(root, |_| false).files.len();

    let found = gallery(root, None, &|_| {}).unwrap();

    assert!(store::is_sealed(&found.photos[0].path));
    let day = phone_backup::gallery::Taken {
        year: 2026,
        month: 2,
        day: 28,
        minute: 0,
    };
    assert_eq!(on_this_day(&found.photos, day).years, [(2020, vec![0])]);
    assert_eq!(
        phone_backup::disk::walk(root, |_| false).files.len(),
        before
    );

    password::forget(root);
    assert_eq!(
        gallery(root, None, &|_| {}).err(),
        Some(JobError::Locked),
        "names and dates stay hidden until the password is entered"
    );
}

#[test]
fn a_backup_without_photos_is_an_empty_gallery() {
    let root = folder();
    put(root.path(), &[("data/sms.txt", "No result found.\n")]);

    let found = gallery(root.path(), None, &|_| {}).unwrap();

    assert!(found.photos.is_empty());
    assert!(found.months().is_empty());
}
