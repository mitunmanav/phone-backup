//! Temporary folders for plain copies of files on their way to the phone through adb.exe:
//! opened sealed files, and files whose path is too long for it. App installers always go this
//! way; restored files only when the direct way (`Device::send`, which sends them as they are
//! read) is missing or fails. Each is deleted when dropped; folders left by a crash or a killed
//! app are deleted by a later restore once they are a day old.

use crate::backup::too_long;
use crate::disk::{BackupRel, BackupRoot};
use crate::store::{copy_hashed, copy_plain, copy_read_hashed, is_sealed};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// True when the file at `local` goes to the phone through a plain copy in a scratch folder:
/// adb.exe sends a file as it is on disk, so it cannot send a sealed one, nor one whose path is
/// too long for it.
pub(super) fn needs_copy(local: &Path) -> bool {
    // Sealed or not, asked here and not in store: what adb.exe can read is this module's rule.
    is_sealed(local) || too_long(local)
}

/// Start of every scratch folder's name in the temp folder.
const PREFIX: &str = "phone-backup-push-";

/// A folder older than this was left by an app that did not end cleanly: no restore waits a
/// day between two batches.
const STALE: Duration = Duration::from_secs(24 * 60 * 60);

/// A temporary folder, deleted with everything in it when dropped.
#[derive(Debug)]
pub(super) struct Scratch {
    dir: PathBuf,
    next: usize,
}

impl Scratch {
    /// A new, empty folder in the system's temp folder. Old ones left behind are removed first.
    pub(super) fn new() -> std::io::Result<Self> {
        Self::new_in(&std::env::temp_dir())
    }

    fn new_in(temp: &Path) -> std::io::Result<Self> {
        sweep(temp, SystemTime::now());
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let name = format!("{PREFIX}{}-{stamp}", std::process::id());
        let dir = temp.at(&BackupRel::new(&name).ok_or(std::io::ErrorKind::InvalidInput)?);
        fs::create_dir_all(&dir)?;
        Ok(Self { dir, next: 0 })
    }

    /// A new empty sub-folder, for one batch of files that must keep their own names.
    pub(super) fn batch(&mut self) -> std::io::Result<PathBuf> {
        self.next += 1;
        let dir = self
            .dir
            .at(&BackupRel::fixed("batch").numbered('-', self.next));
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// The file to push for `local`: `local` itself, or a plain copy named `name` in `into`
    /// when it is sealed or its path is too long for adb.exe. The copy gets `mtime` (Unix
    /// seconds) as its time, so the phone shows the file's own date, not today's. With a copy
    /// and `need_sum` comes the SHA-256 of its bytes, those the phone gets, made as they are
    /// written. Fails when a copy is needed and there is no folder for it.
    pub(super) fn pushable(
        local: &Path,
        name: &str,
        mtime: i64,
        into: Option<&Path>,
        need_sum: bool,
    ) -> std::io::Result<(PathBuf, Option<String>)> {
        if !needs_copy(local) {
            return Ok((local.to_path_buf(), None));
        }
        let into = into.ok_or(std::io::ErrorKind::NotFound)?;
        let copy = into.at(&BackupRel::new(name).ok_or(std::io::ErrorKind::InvalidInput)?);
        // A new file, written whole and opened if sealed: it never takes the original's
        // read-only mark, so it can take its time below.
        let sum = match need_sum {
            true => Some(copy_hashed(local, &copy, None)?.sum),
            false => {
                copy_plain(local, &copy, None)?;
                None
            }
        };
        if mtime > 0 {
            let when = UNIX_EPOCH + Duration::from_secs(mtime as u64);
            fs::File::options()
                .write(true)
                .open(&copy)?
                .set_modified(when)?;
        }
        Ok((copy, sum))
    }

    /// The plain copy, named `name` in `into`, of the file at `local` (one [`needs_copy`] sends
    /// through a copy), whose bytes as stored must have the SHA-256 `sum`. They are hashed as the
    /// copy is made, so the file is read once. Ok(None), with no copy left, when they do not
    /// match: the file is damaged.
    pub(super) fn opened_if_whole(
        local: &Path,
        name: &str,
        into: Option<&Path>,
        sum: &str,
    ) -> std::io::Result<Option<PathBuf>> {
        let into = into.ok_or(std::io::ErrorKind::NotFound)?;
        let copy = into.at(&BackupRel::new(name).ok_or(std::io::ErrorKind::InvalidInput)?);
        let read = copy_read_hashed(local, &copy)?;
        if read.eq_ignore_ascii_case(sum) {
            return Ok(Some(copy));
        }
        fs::remove_file(&copy)?;
        Ok(None)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Removes scratch folders in `temp` not changed for a day before `now`. Runs before each
/// restore and at app start, so plain copies a crash left never wait for the next restore.
pub fn sweep(temp: &Path, now: SystemTime) {
    for entry in fs::read_dir(temp).into_iter().flatten().flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age > STALE));
        let ours = entry.file_name().to_string_lossy().starts_with(PREFIX);
        if ours && old && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scratch_folder_is_deleted_when_dropped() {
        let temp = tempfile::tempdir().unwrap();
        let mut scratch = Scratch::new_in(temp.path()).unwrap();
        fs::write(scratch.batch().unwrap().join("a"), "x").unwrap();
        drop(scratch);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    fn names(temp: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(temp)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn folders_left_a_day_ago_are_swept() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["phone-backup-push-1-1", "other"] {
            fs::create_dir(temp.path().join(name)).unwrap();
        }
        sweep(temp.path(), SystemTime::now() + 2 * STALE);
        assert_eq!(names(temp.path()), ["other"]);
    }

    #[test]
    fn a_folder_in_use_today_is_kept() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("phone-backup-push-1-1")).unwrap();
        sweep(temp.path(), SystemTime::now());
        assert_eq!(names(temp.path()), ["phone-backup-push-1-1"]);
    }

    #[test]
    fn a_plain_short_file_is_pushed_as_it_is() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.jpg");
        fs::write(&file, "x").unwrap();
        let (at, sum) = Scratch::pushable(&file, "a.jpg", 0, None, true).unwrap();
        assert_eq!((at, sum), (file, None));
    }

    #[test]
    fn a_copy_comes_with_the_sum_of_its_bytes_only_when_it_is_needed() {
        let temp = tempfile::tempdir().unwrap();
        let deep = temp.path().join("d".repeat(240));
        fs::create_dir(&deep).unwrap();
        let file = deep.join("a.jpg");
        fs::write(&file, "x").unwrap();
        let mut scratch = Scratch::new_in(temp.path()).unwrap();
        let (first, second) = (scratch.batch().unwrap(), scratch.batch().unwrap());

        let (_, without) = Scratch::pushable(&file, "a.jpg", 0, Some(&first), false).unwrap();
        let (copy, with) = Scratch::pushable(&file, "a.jpg", 0, Some(&second), true).unwrap();

        assert_eq!(without, None);
        assert_eq!(with, Some(crate::backup::sha256(&copy).unwrap()));
        assert_eq!(
            with.as_deref(),
            Some("2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881")
        );
    }

    /// Windows only: its old 260-letter limit on a path has no match on Linux.
    #[cfg(windows)]
    #[test]
    fn a_read_only_file_with_a_long_path_still_gets_a_dated_copy() {
        let temp = tempfile::tempdir().unwrap();
        let deep = temp.path().join("d".repeat(240));
        fs::create_dir(&deep).unwrap();
        let file = deep.join("a.jpg");
        fs::write(&file, "x").unwrap();
        let mut perms = fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&file, perms).unwrap();
        let mut scratch = Scratch::new_in(temp.path()).unwrap();
        let into = scratch.batch().unwrap();

        let got = Scratch::pushable(&file, "a.jpg", 1_700_000_000, Some(&into), true);

        let mut perms = fs::metadata(&file).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&file, perms).unwrap();
        let (copy, sum) = got.unwrap();
        assert_eq!(copy, into.join("a.jpg"));
        assert!(sum.is_some());
        let when = fs::metadata(&copy).unwrap().modified().unwrap();
        assert_eq!(when, UNIX_EPOCH + Duration::from_secs(1_700_000_000));
    }
}
