//! Apple backups made into backup folders: an Apple Devices or iTunes backup on this computer
//! becomes a backup the Read page, exports and checks open like any other.

use crate::common::folder;
use phone_backup::apple_backup::{IPHONE_ID, find_backups, import_backup};
use phone_backup::backup::verify;
use plist::{Dictionary, Value};
use rusqlite::Connection;
use sha1::{Digest, Sha1};
use std::fs;
use std::path::{Path, PathBuf};

/// A plain Apple backup of an iPhone named `name`, in Apple's layout, holding `files`
/// (domain, path, bytes).
fn apple_backup(parent: &Path, name: &str, files: &[(&str, &str, Vec<u8>)]) -> PathBuf {
    let dir = parent.join("00008110-001A2B3C4D5E");
    fs::create_dir_all(&dir).unwrap();
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE Files (fileID TEXT PRIMARY KEY, domain TEXT, relativePath TEXT, flags INTEGER, file BLOB);",
    )
    .unwrap();
    for (domain, path, bytes) in files {
        let id: String = Sha1::digest(format!("{domain}-{path}").as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        db.execute(
            "INSERT INTO Files VALUES (?1, ?2, ?3, 1, NULL)",
            rusqlite::params![id, domain, path],
        )
        .unwrap();
        fs::create_dir_all(dir.join(&id[..2])).unwrap();
        fs::write(dir.join(&id[..2]).join(&id), bytes).unwrap();
    }
    fs::write(
        dir.join("Manifest.db"),
        db.serialize("main").unwrap().to_vec(),
    )
    .unwrap();
    let mut info = Dictionary::new();
    info.insert("Device Name".into(), name.into());
    info.insert("Unique Identifier".into(), "00008110-001A2B3C4D5E".into());
    Value::Dictionary(info)
        .to_file_xml(dir.join("Info.plist"))
        .unwrap();
    let mut manifest = Dictionary::new();
    manifest.insert("IsEncrypted".into(), false.into());
    Value::Dictionary(manifest)
        .to_file_xml(dir.join("Manifest.plist"))
        .unwrap();
    dir
}

fn database(sql: &str) -> Vec<u8> {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch(sql).unwrap();
    db.serialize("main").unwrap().to_vec()
}

fn an_iphone(parent: &Path) -> PathBuf {
    let book = database(
        "CREATE TABLE ABPerson (ROWID INTEGER PRIMARY KEY, First TEXT, Last TEXT);
         CREATE TABLE ABMultiValue (UID INTEGER PRIMARY KEY, record_id INTEGER, property INTEGER, label INTEGER, value TEXT);
         INSERT INTO ABPerson VALUES (1, 'Ravi', 'Kumar');
         INSERT INTO ABMultiValue VALUES (1, 1, 3, NULL, '+919876543210');",
    );
    let sms = database(
        "CREATE TABLE handle (ROWID INTEGER PRIMARY KEY, id TEXT);
         CREATE TABLE message (ROWID INTEGER PRIMARY KEY, text TEXT, handle_id INTEGER, date INTEGER, is_from_me INTEGER);
         INSERT INTO handle VALUES (1, '+919876543210');
         INSERT INTO message VALUES (1, 'See you at 6', 1, 788918400000000000, 0);",
    );
    apple_backup(
        parent,
        "Asha's iPhone",
        &[
            (
                "HomeDomain",
                "Library/AddressBook/AddressBook.sqlitedb",
                book,
            ),
            ("HomeDomain", "Library/SMS/sms.db", sms),
            (
                "CameraRollDomain",
                "Media/DCIM/100APPLE/IMG_0001.HEIC",
                b"a photo".to_vec(),
            ),
        ],
    )
}

#[test]
fn an_apple_backup_becomes_a_backup_folder_the_app_reads() {
    let apple = folder();
    let dest = folder();
    let source = an_iphone(apple.path());

    let s = import_backup(&source, None, dest.path(), &|_| {}).unwrap();

    let root = dest.path().join("Asha's iPhone_00008110");
    assert_eq!(s.root, root);
    assert_eq!(
        fs::read(root.join("files/DCIM/100APPLE/IMG_0001.HEIC")).unwrap(),
        b"a photo"
    );
    assert_eq!(
        fs::read_to_string(root.join(IPHONE_ID)).unwrap(),
        "00008110-001A2B3C4D5E\n"
    );
    let book = phone_backup::export::book_as_of(&root, None).unwrap();
    assert_eq!(book.contacts.len(), 1);
    assert!(
        book.threads[0].who.starts_with("Ravi Kumar"),
        "{}",
        book.threads[0].who
    );
    assert_eq!(book.threads[0].messages[0].text, "See you at 6");
    assert!(verify(&root, &|_| {}).unwrap().starts_with("All "));
}

#[test]
fn importing_again_copies_nothing_new() {
    let apple = folder();
    let dest = folder();
    let source = an_iphone(apple.path());
    import_backup(&source, None, dest.path(), &|_| {}).unwrap();

    let s = import_backup(&source, None, dest.path(), &|_| {}).unwrap();

    assert_eq!(s.copied, 0);
    assert_eq!(s.files, 1);
}

#[test]
fn backups_in_a_folder_are_found() {
    let apple = folder();
    an_iphone(apple.path());

    let found = find_backups(&[apple.path().to_path_buf()]);

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "Asha's iPhone");
}

#[test]
fn a_folder_that_is_not_an_apple_backup_is_said_so() {
    let dest = folder();

    let Err(e) = import_backup(dest.path(), None, dest.path(), &|_| {}) else {
        panic!("a folder with no Manifest.db was taken for a backup");
    };

    assert!(e.contains("not an iPhone backup"), "{e}");
}
