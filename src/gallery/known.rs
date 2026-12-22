//! The dates of photos read before, so a big backup is not read through again each time. Kept
//! in the app's own folder as numbers alone: no name, folder or picture can be read from them.

use crate::disk;
use crate::export::Taken;
use crate::store;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What a file of dates starts with; another version starts over.
const MARK: &[u8; 8] = b"PBDATES1";

/// The most photos remembered, about 8 MB. Past it the list starts over.
const MOST: usize = 500_000;

/// Dates read this session from backups with a password: never written anywhere.
static SESSION: Mutex<Option<HashMap<u64, u64>>> = Mutex::new(None);

/// Which photo a date is for: a number made of its place in the backup, its size and its time.
/// A photo that changed gets another number, so its date is read again.
pub(super) fn key(root: &Path, path: &Path, size: u64, mtime: i64) -> u64 {
    let plain = store::plain_path(path);
    let mut sum = Sha256::new();
    sum.update(
        plain
            .strip_prefix(root)
            .unwrap_or(&plain)
            .to_string_lossy()
            .replace('\\', "/"),
    );
    sum.update(size.to_le_bytes());
    sum.update(mtime.to_le_bytes());
    let sum: [u8; 32] = sum.finalize().into();
    sum.first_chunk::<8>().map_or(0, |b| u64::from_le_bytes(*b))
}

/// A date as one number; 0 is a photo that says no date.
fn packed(date: Option<Taken>) -> u64 {
    date.map_or(0, |t| {
        [t.year, t.month, t.day, t.minute]
            .into_iter()
            .fold(0, |n, part| (n << 16) | u64::from(part))
    })
}

fn unpacked(n: u64) -> Option<Taken> {
    let [y0, y1, m0, m1, d0, d1, t0, t1] = n.to_be_bytes();
    let part = |a, b| u16::from_be_bytes([a, b]);
    Taken::new([part(y0, y1), part(m0, m1), part(d0, d1)], part(t0, t1))
}

/// The dates remembered.
pub(super) struct Known {
    dates: HashMap<u64, u64>,
    /// The file they are kept in; None for a backup with a password.
    file: Option<PathBuf>,
    learned: bool,
}

impl Known {
    /// The dates read before. With `kept` they stay for the next time the app opens.
    pub(super) fn open(kept: bool) -> Known {
        if kept {
            return Known::from(disk::state_dir().join("photo-dates"));
        }
        let session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        Known {
            dates: session.clone().unwrap_or_default(),
            file: None,
            learned: false,
        }
    }

    fn from(file: PathBuf) -> Known {
        // A file that is missing, cut short or made up is no dates: they are read again.
        let bytes = std::fs::read(&file).unwrap_or_default();
        let dates = bytes
            .strip_prefix(MARK.as_slice())
            .map(|rest| {
                rest.as_chunks::<16>()
                    .0
                    .iter()
                    .filter_map(|pair| {
                        let (key, date) = pair.split_first_chunk::<8>()?;
                        let date = date.first_chunk::<8>()?;
                        Some((u64::from_le_bytes(*key), u64::from_le_bytes(*date)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Known {
            dates,
            file: Some(file),
            learned: false,
        }
    }

    /// The date read before for the photo numbered `key`: Some(None) when it says none, None when
    /// it was never read.
    pub(super) fn get(&self, key: u64) -> Option<Option<Taken>> {
        self.dates.get(&key).map(|&n| unpacked(n))
    }

    pub(super) fn learn(&mut self, key: u64, date: Option<Taken>) {
        let date = packed(date);
        if self.dates.get(&key) == Some(&date) {
            return;
        }
        if self.dates.len() >= MOST {
            self.dates.clear();
        }
        self.dates.insert(key, date);
        self.learned = true;
    }

    /// Keeps what was learned. A list that cannot be saved is only made again next time.
    pub(super) fn save(self) {
        if !self.learned {
            return;
        }
        let Some(file) = self.file else {
            let mut session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
            *session = Some(self.dates);
            return;
        };
        let mut bytes = MARK.to_vec();
        for (key, date) in self.dates {
            bytes.extend(key.to_le_bytes());
            bytes.extend(date.to_le_bytes());
        }
        if let Some(folder) = file.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let _ = disk::write_whole(&file, &bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_day() -> Option<Taken> {
        Taken::new([2024, 8, 17], 930)
    }

    #[test]
    fn dates_come_back_after_the_app_was_closed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Phone Backup/photo-dates");
        let mut known = Known::from(file.clone());
        known.learn(1, a_day());
        known.learn(2, None);
        known.save();

        let known = Known::from(file);

        assert_eq!(known.get(1), Some(a_day()));
        assert_eq!(known.get(2), Some(None), "read, and it said no date");
        assert_eq!(known.get(3), None, "never read");
    }

    #[test]
    fn the_file_names_no_photo() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("photo-dates");
        let photo = dir.path().join("files/DCIM/Secret/IMG_1.jpg");
        let mut known = Known::from(file.clone());
        known.learn(key(dir.path(), &photo, 10, 20), a_day());
        known.save();

        let bytes = std::fs::read(&file).unwrap();

        assert_eq!(bytes.len(), 8 + 16);
        assert!(!bytes.windows(3).any(|w| w == b"IMG" || w == b"Sec"));
    }

    #[test]
    fn a_damaged_list_is_no_list() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("photo-dates");
        for bytes in [
            &b""[..],
            b"PBDATES0\x01\x02",
            b"PBDATES1\x01\x02",
            &[0xff; 40],
        ] {
            std::fs::write(&file, bytes).unwrap();
            assert!(Known::from(file.clone()).dates.is_empty());
        }
        // A day that is none, as a damaged number can hold, is no date.
        assert_eq!(unpacked(u64::MAX), None);
    }

    #[test]
    fn a_changed_photo_is_read_again() {
        let root = Path::new("backup");
        let photo = root.join("files/a.jpg");
        let was = key(root, &photo, 10, 20);
        assert_eq!(was, key(root, &photo, 10, 20));
        assert_ne!(was, key(root, &photo, 11, 20));
        assert_ne!(was, key(root, &photo, 10, 21));
        assert_ne!(was, key(root, &root.join("files/b.jpg"), 10, 20));
    }
}
