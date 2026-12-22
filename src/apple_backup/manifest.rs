//! An Apple backup opened: `Manifest.db`, the map from each iPhone file (its domain and path) to
//! the stored copy named by its SHA-1, opened with the backup password when the iPhone
//! encrypted it. Files are read into memory or streamed, and never written out plain.

use super::crypto::{Decrypting, decrypt_blocks};
use super::info::{BackupInfo, dictionary, read_info};
use super::keybag::{ClassKeys, Keybag, Unlock};
use plist::{Dictionary, Value};
use rusqlite::{Connection, OptionalExtension};
use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// The largest database or settings file read whole into memory: 1 GB. Larger is damage.
const MOST_IN_MEMORY: u64 = 1 << 30;

/// Why an Apple backup did not open, said so the user knows what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// Not an Apple backup, or one this app cannot read; the words say which.
    NotABackup(String),
    /// The iPhone encrypted it, and no password was given.
    NeedsPassword,
    WrongPassword,
    Damaged(String),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenError::NotABackup(why) => f.write_str(why),
            OpenError::NeedsPassword => f.write_str(
                "This iPhone backup is encrypted. Type the iPhone's backup password: the one set in the Apple Devices app or iTunes, not the iPhone's passcode.",
            ),
            OpenError::WrongPassword => f.write_str(
                "That is not this backup's password. It is the iPhone backup password set in the Apple Devices app or iTunes, not the iPhone's passcode. Apple gives no way round a forgotten one.",
            ),
            OpenError::Damaged(why) => write!(f, "This iPhone backup is damaged: {why}"),
        }
    }
}

/// One file the backup holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    /// The stored file's name: the SHA-1 of its domain and path, in hex.
    pub id: String,
    pub domain: String,
    /// Its path on the iPhone inside its domain, such as `Library/SMS/sms.db`.
    pub path: String,
    /// Its size on the iPhone, when the backup says.
    pub size: Option<u64>,
    /// When it last changed on the iPhone, in seconds since 1970, when the backup says.
    pub modified: Option<i64>,
    /// In an encrypted backup: its protection class and its own wrapped key.
    key: Option<FileKey>,
}

/// An Apple backup, open for reading.
pub struct Opened {
    info: BackupInfo,
    db: Connection,
    keys: Option<ClassKeys>,
}

impl fmt::Debug for Opened {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Opened").field("info", &self.info).finish()
    }
}

/// `bytes`, an SQLite database, opened read only in memory. A database left in write-ahead
/// mode is read as an ordinary one: in memory there is no log beside it.
pub(crate) fn in_memory(bytes: &[u8]) -> Result<Connection, String> {
    if !bytes.starts_with(b"SQLite format 3\0") {
        return Err("it is not an SQLite database".into());
    }
    let mut copy = Zeroizing::new(bytes.to_vec());
    for at in [18, 19] {
        if let Some(b) = copy.get_mut(at) {
            *b = 1;
        }
    }
    let mut conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
    let len = copy.len();
    conn.deserialize_read_exact("main", copy.as_slice(), len, true)
        .map_err(|e| e.to_string())?;
    Ok(conn)
}

/// The value an archived object's `UID` points at, inside `objects`.
fn pointed<'a>(objects: &'a [Value], value: Option<&Value>) -> Option<&'a Value> {
    let Value::Uid(uid) = value? else {
        return None;
    };
    objects.get(usize::try_from(uid.get()).ok()?)
}

/// A file's protection class and its own key, still wrapped, in an encrypted backup.
type FileKey = (u32, Vec<u8>);

/// What a file's archived record (the `file` column) says: size, change time and, in an
/// encrypted backup, protection class and wrapped key.
fn record(blob: &[u8]) -> (Option<u64>, Option<i64>, Option<FileKey>) {
    let Some(archive) = Value::from_reader(io::Cursor::new(blob))
        .ok()
        .and_then(Value::into_dictionary)
    else {
        return (None, None, None);
    };
    let objects = archive
        .get("$objects")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let root = archive
        .get("$top")
        .and_then(Value::as_dictionary)
        .and_then(|top| pointed(objects, top.get("root")))
        .and_then(Value::as_dictionary);
    let Some(file) = root else {
        return (None, None, None);
    };
    let size = file.get("Size").and_then(Value::as_unsigned_integer);
    let modified = file.get("LastModified").and_then(Value::as_signed_integer);
    let class = file
        .get("ProtectionClass")
        .and_then(Value::as_unsigned_integer)
        .and_then(|c| u32::try_from(c).ok());
    let wrapped = pointed(objects, file.get("EncryptionKey"))
        .and_then(Value::as_dictionary)
        .and_then(|k| k.get("NS.data"))
        .and_then(Value::as_data)
        .and_then(|d| d.get(4..))
        .map(<[u8]>::to_vec);
    (size, modified, class.zip(wrapped))
}

fn read_capped(path: &Path) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    if file.metadata()?.len() > MOST_IN_MEMORY {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the file is too large to be one of the iPhone's databases",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MOST_IN_MEMORY).read_to_end(&mut bytes)?;
    Ok(bytes)
}

impl Opened {
    /// Opens the Apple backup in `folder`. An encrypted one needs its `password`.
    pub fn open(folder: &Path, password: Option<&str>) -> Result<Opened, OpenError> {
        let info = read_info(folder).map_err(OpenError::NotABackup)?;
        let mut manifest_db = folder.to_path_buf();
        manifest_db.push("Manifest.db");
        let stored = read_capped(&manifest_db)
            .map_err(|e| OpenError::Damaged(format!("Manifest.db cannot be read ({e}).")))?;
        let (plain, keys) = if info.encrypted {
            let Some(password) = password else {
                return Err(OpenError::NeedsPassword);
            };
            let mut at = folder.to_path_buf();
            at.push("Manifest.plist");
            let manifest = dictionary(&at).unwrap_or_default();
            let keys = unlock(&manifest, password)?;
            let plain = manifest_db_key(&manifest, &keys)
                .and_then(|key| decrypt_blocks(&key, &stored))
                .ok_or_else(|| {
                    OpenError::Damaged("its list of files does not open with its key.".into())
                })?;
            (plain, Some(keys))
        } else {
            (Zeroizing::new(stored), None)
        };
        let db = in_memory(&plain)
            .map_err(|e| OpenError::Damaged(format!("Manifest.db cannot be read ({e}).")))?;
        let has_files: Option<i64> = db
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'Files'",
                [],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        if has_files.is_none() {
            return Err(OpenError::NotABackup(
                "This iPhone backup is from iOS 9 or older, which this app does not read. Back the iPhone up again with a newer iOS.".into(),
            ));
        }
        Ok(Opened { info, db, keys })
    }

    pub fn info(&self) -> &BackupInfo {
        &self.info
    }

    fn entries(&self, sql: &str, params: &[&str]) -> Vec<Entry> {
        let Ok(mut query) = self.db.prepare(sql) else {
            return Vec::new();
        };
        let rows = query.query_map(rusqlite::params_from_iter(params), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<Vec<u8>>>(3)?,
            ))
        });
        let Ok(rows) = rows else {
            return Vec::new();
        };
        rows.flatten()
            .filter(|(id, ..)| id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(|(id, domain, path, blob)| {
                let (size, modified, key) = blob.as_deref().map(record).unwrap_or_default();
                let mut entry = Entry {
                    id: id.to_ascii_lowercase(),
                    domain,
                    path,
                    size,
                    modified,
                    key,
                };
                // In a plain backup the stored file is the file itself.
                if entry.size.is_none() && self.keys.is_none() {
                    entry.size = std::fs::metadata(self.stored_path(&entry))
                        .ok()
                        .map(|m| m.len());
                }
                entry
            })
            .collect()
    }

    /// The file at `path` in `domain`, when the backup holds it.
    pub(crate) fn find(&self, domain: &str, path: &str) -> Option<Entry> {
        self.entries(
            "SELECT fileID, domain, relativePath, file FROM Files WHERE domain = ?1 AND relativePath = ?2 AND flags = 1",
            &[domain, path],
        )
        .into_iter()
        .next()
    }

    /// The files in `domain` whose path starts with `prefix`, by path.
    pub(crate) fn find_under(&self, domain: &str, prefix: &str) -> Vec<Entry> {
        let mut found = self.entries(
            "SELECT fileID, domain, relativePath, file FROM Files WHERE domain = ?1 AND flags = 1 ORDER BY relativePath",
            &[domain],
        );
        found.retain(|e| e.path.starts_with(prefix));
        found
    }

    /// Where the stored copy of `entry` is.
    fn stored_path(&self, entry: &Entry) -> PathBuf {
        let mut path = self.info.folder.clone();
        path.push(entry.id.get(..2).unwrap_or_default());
        path.push(&entry.id);
        path
    }

    /// The plain bytes of `entry`, read as a stream.
    pub(crate) fn reader(&self, entry: &Entry) -> io::Result<Box<dyn Read + Send>> {
        let file = BufReader::new(File::open(self.stored_path(entry))?);
        match (&self.keys, &entry.key) {
            (None, _) => Ok(Box::new(file)),
            (Some(keys), Some((class, wrapped))) => {
                let key = keys.unwrap(*class, wrapped).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{} does not open with its key", entry.path),
                    )
                })?;
                Ok(Box::new(Decrypting::new(file, &key)?))
            }
            (Some(_), None) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the backup gives no key for {}", entry.path),
            )),
        }
    }

    /// The plain bytes of `entry`, read whole: for databases and small files.
    pub(crate) fn read(&self, entry: &Entry) -> io::Result<Zeroizing<Vec<u8>>> {
        let mut bytes = Zeroizing::new(Vec::new());
        self.reader(entry)?
            .take(MOST_IN_MEMORY)
            .read_to_end(&mut bytes)?;
        if let (Some(size), None) = (entry.size, &self.keys)
            && (bytes.len() as u64) < size
        {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("{} is shorter than the backup says", entry.path),
            ));
        }
        if let Some(size) = entry.size.and_then(|s| usize::try_from(s).ok())
            && self.keys.is_some()
            && bytes.len() > size
        {
            bytes.truncate(size);
        }
        Ok(bytes)
    }

    /// The SQLite database at `path` in `domain`, opened in memory. Ok(None) when the backup
    /// does not hold it (the iPhone may keep that in iCloud only); Err when it cannot be read.
    pub(crate) fn database(&self, domain: &str, path: &str) -> Result<Option<Connection>, String> {
        let Some(entry) = self.find(domain, path) else {
            return Ok(None);
        };
        let bytes = self
            .read(&entry)
            .map_err(|e| format!("{path} cannot be read ({e})"))?;
        in_memory(&bytes)
            .map(Some)
            .map_err(|e| format!("{path} cannot be read ({e})"))
    }
}

/// The class keys of the encrypted backup whose `Manifest.plist` is `manifest`.
fn unlock(manifest: &Dictionary, password: &str) -> Result<ClassKeys, OpenError> {
    let bag = manifest
        .get("BackupKeyBag")
        .and_then(Value::as_data)
        .and_then(Keybag::read)
        .ok_or_else(|| OpenError::Damaged("its key bag cannot be read.".into()))?;
    bag.unlock(password).map_err(|e| match e {
        Unlock::WrongPassword => OpenError::WrongPassword,
        Unlock::Damaged => OpenError::Damaged("its key bag holds no keys.".into()),
    })
}

/// The key `Manifest.db` is encrypted with: `ManifestKey` is its protection class, four bytes
/// little-endian, then the key wrapped with that class's key.
fn manifest_db_key(manifest: &Dictionary, keys: &ClassKeys) -> Option<Zeroizing<Vec<u8>>> {
    let data = manifest.get("ManifestKey").and_then(Value::as_data)?;
    let class = u32::from_le_bytes(data.get(..4)?.try_into().ok()?);
    keys.unwrap(class, data.get(4..)?)
}

/// Builds Apple backups for tests: plain or encrypted, the way an iPhone writes them.
#[cfg(test)]
pub(crate) mod make {
    use super::super::crypto::make::{encrypt, wrap_key};
    use super::super::info::make::info_files;
    use super::super::keybag::make::keybag;
    use plist::{Dictionary, Uid, Value};
    use rusqlite::Connection;
    use sha1::{Digest, Sha1};
    use std::fs;
    use std::path::{Path, PathBuf};

    /// The key of every file in a test backup, before it is wrapped with class 3's key.
    const FILE_KEY: [u8; 32] = [0x5A; 32];

    /// An Apple backup being built in a folder.
    pub(crate) struct Built {
        pub folder: PathBuf,
        /// The backup password, when encrypted.
        password: Option<String>,
        files: Vec<(String, String, String, Vec<u8>)>,
    }

    pub(crate) fn file_id(domain: &str, path: &str) -> String {
        let digest = Sha1::digest(format!("{domain}-{path}").as_bytes());
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn record(size: u64, encrypted: bool) -> Vec<u8> {
        let mut file = Dictionary::new();
        file.insert("Size".into(), size.into());
        file.insert("LastModified".into(), 1_767_225_600i64.into());
        file.insert("ProtectionClass".into(), 3u64.into());
        let mut objects = vec![Value::String("$null".into())];
        if encrypted {
            file.insert("EncryptionKey".into(), Value::Uid(Uid::new(2)));
        }
        objects.push(Value::Dictionary(file));
        if encrypted {
            let mut key = 3u32.to_le_bytes().to_vec();
            key.extend(wrap_key(&[3; 32], &FILE_KEY));
            let mut data = Dictionary::new();
            data.insert("NS.data".into(), Value::Data(key));
            objects.push(Value::Dictionary(data));
        }
        let mut top = Dictionary::new();
        top.insert("root".into(), Value::Uid(Uid::new(1)));
        let mut archive = Dictionary::new();
        archive.insert("$objects".into(), Value::Array(objects));
        archive.insert("$top".into(), Value::Dictionary(top));
        let mut out = Vec::new();
        Value::Dictionary(archive)
            .to_writer_binary(&mut out)
            .unwrap();
        out
    }

    impl Built {
        pub(crate) fn new(parent: &Path, password: Option<&str>) -> Built {
            let folder = parent.join("00008110-001A2B3C4D5E");
            fs::create_dir_all(&folder).unwrap();
            Built {
                folder,
                password: password.map(String::from),
                files: Vec::new(),
            }
        }

        pub(crate) fn file(&mut self, domain: &str, path: &str, bytes: &[u8]) -> &mut Self {
            self.files.push((
                file_id(domain, path),
                domain.into(),
                path.into(),
                bytes.to_vec(),
            ));
            self
        }

        /// An SQLite database made by `sql`, stored at `path` in `domain`.
        pub(crate) fn database(&mut self, domain: &str, path: &str, sql: &str) -> &mut Self {
            let mut conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(sql).unwrap();
            let bytes = conn.serialize("main").unwrap().to_vec();
            self.file(domain, path, &bytes)
        }

        /// Writes the backup's files, `Manifest.db` and its property lists.
        pub(crate) fn write(&self) -> PathBuf {
            let encrypted = self.password.is_some();
            let mut db = Connection::open_in_memory().unwrap();
            db.execute_batch(
                "CREATE TABLE Files (fileID TEXT PRIMARY KEY, domain TEXT, relativePath TEXT, flags INTEGER, file BLOB);",
            )
            .unwrap();
            for (id, domain, path, bytes) in &self.files {
                db.execute(
                    "INSERT INTO Files VALUES (?1, ?2, ?3, 1, ?4)",
                    rusqlite::params![id, domain, path, record(bytes.len() as u64, encrypted)],
                )
                .unwrap();
                let dir = self.folder.join(&id[..2]);
                fs::create_dir_all(&dir).unwrap();
                let stored = if encrypted {
                    encrypt(&FILE_KEY, bytes, true)
                } else {
                    bytes.clone()
                };
                fs::write(dir.join(id), stored).unwrap();
            }
            let manifest_db = db.serialize("main").unwrap().to_vec();
            let mut manifest = Dictionary::new();
            manifest.insert("IsEncrypted".into(), encrypted.into());
            if let Some(password) = &self.password {
                let manifest_key = [0x33u8; 32];
                manifest.insert("BackupKeyBag".into(), Value::Data(keybag(password)));
                let mut wrapped = 4u32.to_le_bytes().to_vec();
                wrapped.extend(wrap_key(&[4; 32], &manifest_key));
                manifest.insert("ManifestKey".into(), Value::Data(wrapped));
                fs::write(
                    self.folder.join("Manifest.db"),
                    encrypt(&manifest_key, &manifest_db, false),
                )
                .unwrap();
            } else {
                fs::write(self.folder.join("Manifest.db"), manifest_db).unwrap();
            }
            info_files(
                &self.folder,
                "Asha's iPhone",
                "00008110-001A2B3C4D5E",
                manifest,
            );
            self.folder.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::make::Built;
    use super::*;

    fn backup(dir: &Path, password: Option<&str>) -> PathBuf {
        Built::new(dir, password)
            .file("HomeDomain", "Library/Notes/a.txt", b"first note")
            .file(
                "CameraRollDomain",
                "Media/DCIM/100APPLE/IMG_0001.HEIC",
                &[9; 5000],
            )
            .database(
                "HomeDomain",
                "Library/SMS/sms.db",
                "CREATE TABLE t (x); INSERT INTO t VALUES ('hello');",
            )
            .write()
    }

    #[test]
    fn a_plain_backup_opens_and_its_files_read() {
        let dir = tempfile::tempdir().unwrap();
        let opened = Opened::open(&backup(dir.path(), None), None).unwrap();

        let note = opened.find("HomeDomain", "Library/Notes/a.txt").unwrap();

        assert_eq!(opened.read(&note).unwrap().as_slice(), b"first note");
        assert_eq!(note.size, Some(10));
        assert_eq!(opened.info().name, "Asha's iPhone");
    }

    #[test]
    fn an_encrypted_backup_opens_with_its_password() {
        let dir = tempfile::tempdir().unwrap();
        let opened = Opened::open(&backup(dir.path(), Some("pass 1")), Some("pass 1")).unwrap();

        let photo = opened
            .find("CameraRollDomain", "Media/DCIM/100APPLE/IMG_0001.HEIC")
            .unwrap();
        let sms = opened
            .database("HomeDomain", "Library/SMS/sms.db")
            .unwrap()
            .unwrap();
        let said: String = sms.query_row("SELECT x FROM t", [], |r| r.get(0)).unwrap();

        assert_eq!(opened.read(&photo).unwrap().as_slice(), [9; 5000]);
        assert_eq!(said, "hello");
    }

    #[test]
    fn an_encrypted_backup_needs_the_right_password() {
        let dir = tempfile::tempdir().unwrap();
        let folder = backup(dir.path(), Some("pass 1"));

        assert_eq!(
            Opened::open(&folder, None).unwrap_err(),
            OpenError::NeedsPassword
        );
        assert_eq!(
            Opened::open(&folder, Some("pass 2")).unwrap_err(),
            OpenError::WrongPassword
        );
    }

    #[test]
    fn lists_files_under_a_folder_and_domains() {
        let dir = tempfile::tempdir().unwrap();
        let opened = Opened::open(&backup(dir.path(), None), None).unwrap();

        let photos = opened.find_under("CameraRollDomain", "Media/DCIM/");

        assert_eq!(photos.len(), 1);
        assert!(opened.find("HomeDomain", "nothing").is_none());
        assert!(
            opened
                .database("HomeDomain", "missing.db")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_missing_stored_file_is_an_error_not_empty() {
        let dir = tempfile::tempdir().unwrap();
        let folder = backup(dir.path(), None);
        let opened = Opened::open(&folder, None).unwrap();
        let note = opened.find("HomeDomain", "Library/Notes/a.txt").unwrap();
        std::fs::remove_file(folder.join(&note.id[..2]).join(&note.id)).unwrap();

        assert!(opened.read(&note).is_err());
    }
}
