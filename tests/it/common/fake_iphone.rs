//! A pretend iPhone: its Apple backup is written the way an iPhone writes one (Apple's layout,
//! `Manifest.db`, the property lists), and its Camera Roll is files in memory.

use phone_backup::iphone::{Details, Iphone, Photo, Progress};
use plist::{Dictionary, Value};
use rusqlite::Connection;
use sha1::{Digest, Sha1};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// An Apple backup in Apple's layout in `parent/<udid>`, holding `files` (domain, path, bytes).
pub fn apple_backup_files(
    parent: &Path,
    udid: &str,
    files: &[(String, String, Vec<u8>)],
) -> PathBuf {
    let dir = parent.join(udid);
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
    let mut manifest = Dictionary::new();
    manifest.insert("IsEncrypted".into(), false.into());
    let mut lockdown = Dictionary::new();
    lockdown.insert("DeviceName".into(), "Asha's iPhone".into());
    lockdown.insert("UniqueDeviceID".into(), udid.into());
    manifest.insert("Lockdown".into(), Value::Dictionary(lockdown));
    Value::Dictionary(manifest)
        .to_file_xml(dir.join("Manifest.plist"))
        .unwrap();
    let mut status = Dictionary::new();
    status.insert("SnapshotState".into(), "finished".into());
    Value::Dictionary(status)
        .to_file_xml(dir.join("Status.plist"))
        .unwrap();
    dir
}

/// An SQLite database made by `sql`, as bytes.
pub fn database(sql: &str) -> Vec<u8> {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch(sql).unwrap();
    db.serialize("main").unwrap().to_vec()
}

/// An iPhone with one contact, one text and photos.
pub struct FakeIphone {
    pub details: Details,
    /// What its Apple backup holds: (domain, path, bytes).
    pub apple: Vec<(String, String, Vec<u8>)>,
    pub photos: RefCell<BTreeMap<String, Vec<u8>>>,
    /// Apple backups it has sent.
    pub backups: Cell<usize>,
    /// The backup password it was given, if any.
    pub password: RefCell<Option<String>>,
    /// Photos it sends before it goes away.
    pub photos_before_gone: Cell<usize>,
}

impl FakeIphone {
    pub fn new() -> FakeIphone {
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
        let mut photos = BTreeMap::new();
        photos.insert("100APPLE/IMG_0001.HEIC".to_string(), b"photo one".to_vec());
        photos.insert("100APPLE/IMG_0002.MOV".to_string(), b"a video".to_vec());
        FakeIphone {
            details: Details {
                udid: "00008110-001A2B3C4D5E".into(),
                name: "Asha's iPhone".into(),
                model: "iPhone15,2".into(),
                ios: "18.2".into(),
                encrypts: false,
            },
            apple: vec![
                (
                    "HomeDomain".into(),
                    "Library/AddressBook/AddressBook.sqlitedb".into(),
                    book,
                ),
                ("HomeDomain".into(), "Library/SMS/sms.db".into(), sms),
            ],
            photos: RefCell::new(photos),
            backups: Cell::new(0),
            password: RefCell::new(None),
            photos_before_gone: Cell::new(usize::MAX),
        }
    }
}

impl Iphone for FakeIphone {
    fn details(&self) -> Result<Details, String> {
        Ok(self.details.clone())
    }

    fn apple_backup(
        &self,
        apple_root: &Path,
        progress: &dyn Fn(Progress) -> bool,
    ) -> Result<(), String> {
        if !progress(Progress {
            percent: 50.0,
            bytes: 10,
        }) {
            return Err("You stopped the backup.".into());
        }
        apple_backup_files(apple_root, &self.details.udid, &self.apple);
        self.backups.set(self.backups.get() + 1);
        Ok(())
    }

    fn set_backup_password(&self, _: &Path, password: &str) -> Result<(), String> {
        *self.password.borrow_mut() = Some(password.into());
        Ok(())
    }

    fn camera_roll(&self) -> Result<Vec<Photo>, String> {
        Ok(self
            .photos
            .borrow()
            .iter()
            .map(|(path, bytes)| Photo {
                path: path.clone(),
                size: bytes.len() as u64,
            })
            .collect())
    }

    fn open_photo<'a>(&'a self, path: &str) -> Result<Box<dyn Read + 'a>, String> {
        let left = self.photos_before_gone.get();
        if left == 0 {
            return Err("The iPhone is no longer connected.".into());
        }
        self.photos_before_gone.set(left - 1);
        let bytes = self
            .photos
            .borrow()
            .get(path)
            .cloned()
            .ok_or("no such photo")?;
        Ok(Box::new(std::io::Cursor::new(bytes)))
    }
}
