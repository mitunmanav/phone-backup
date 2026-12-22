//! iPhone backups from a pretend iPhone into real folders: Apple's backup read into the app's
//! files, photos copied straight from the iPhone, and a second backup adding only what changed.

use crate::common::{FakeIphone, folder};
use phone_backup::backup::verify;
use phone_backup::iphone::{IphonePick, NEEDS_IPHONE_PASSWORD, iphone_backup};
use phone_backup::password::{Scope, set_password};
use std::fs;

#[test]
fn an_iphone_is_backed_up_whole() {
    let phone = FakeIphone::new();
    let dest = folder();

    let s = iphone_backup(&phone, dest.path(), &IphonePick::default(), &|_| {}).unwrap();

    let root = dest.path().join("Asha's iPhone_00008110");
    assert_eq!(s.root, root);
    assert_eq!((s.files, s.copied), (2, 2));
    assert_eq!(
        fs::read(root.join("files/DCIM/100APPLE/IMG_0001.HEIC")).unwrap(),
        b"photo one"
    );
    assert!(
        root.join("apple/00008110-001A2B3C4D5E/Manifest.db")
            .is_file(),
        "Apple's own backup is kept as the iPhone wrote it"
    );
    assert!(
        root.join("apple/00008110-001A2B3C4D5E/Info.plist")
            .is_file()
    );
    let book = phone_backup::export::book_as_of(&root, None).unwrap();
    assert_eq!(book.contacts.len(), 1);
    assert_eq!(book.threads[0].messages[0].text, "See you at 6");
    assert!(verify(&root, &|_| {}).unwrap().starts_with("All "));
    assert!(
        s.notes
            .iter()
            .any(|n| n == "Saved from the iPhone: 1 contact and 1 text."),
        "{:?}",
        s.notes
    );
}

#[test]
fn a_second_backup_copies_only_new_photos() {
    let phone = FakeIphone::new();
    let dest = folder();
    iphone_backup(&phone, dest.path(), &IphonePick::default(), &|_| {}).unwrap();
    phone
        .photos
        .borrow_mut()
        .insert("100APPLE/IMG_0003.HEIC".into(), b"new".to_vec());

    let s = iphone_backup(&phone, dest.path(), &IphonePick::default(), &|_| {}).unwrap();

    assert_eq!((s.files, s.copied), (3, 1));
    assert_eq!(phone.backups.get(), 2);
}

#[test]
fn photos_only_needs_no_apple_backup() {
    let phone = FakeIphone::new();
    let dest = folder();
    let pick = IphonePick {
        personal: false,
        ..IphonePick::default()
    };

    let s = iphone_backup(&phone, dest.path(), &pick, &|_| {}).unwrap();

    assert_eq!(s.files, 2);
    assert_eq!(phone.backups.get(), 0);
}

#[test]
fn a_backup_with_a_password_will_not_keep_apples_copy_plain() {
    let phone = FakeIphone::new();
    let dest = folder();
    let pick = IphonePick {
        personal: false,
        ..IphonePick::default()
    };
    let s = iphone_backup(&phone, dest.path(), &pick, &|_| {}).unwrap();
    set_password(&s.root, "pw", Scope::All).unwrap();
    phone_backup::password::forget(&s.root);
    phone_backup::password::unlock(&s.root, "pw").unwrap();

    let e = match iphone_backup(&phone, dest.path(), &IphonePick::default(), &|_| {}) {
        Err(e) => e,
        Ok(_) => panic!("backed up Apple's copy plain into a backup with a password"),
    };

    assert_eq!(e, NEEDS_IPHONE_PASSWORD);
    assert_eq!(phone.backups.get(), 0);
}

#[test]
fn turning_on_call_history_gives_the_iphone_its_backup_password() {
    let phone = FakeIphone::new();
    let dest = folder();
    let pick = IphonePick {
        personal: false,
        new_password: Some(zeroize::Zeroizing::new("open sesame".into())),
        ..IphonePick::default()
    };

    iphone_backup(&phone, dest.path(), &pick, &|_| {}).unwrap();

    assert_eq!(phone.password.borrow().as_deref(), Some("open sesame"));
}

#[test]
fn an_iphone_that_goes_away_mid_photos_says_so_and_keeps_what_arrived() {
    let phone = FakeIphone::new();
    phone.photos_before_gone.set(1);
    let dest = folder();

    let s = iphone_backup(&phone, dest.path(), &IphonePick::default(), &|_| {}).unwrap();

    assert_eq!(s.files, 1);
    assert!(
        s.problems
            .iter()
            .any(|p| p.starts_with("1 photos or videos could not be copied")),
        "{:?}",
        s.problems
    );
}
