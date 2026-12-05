//! Staging files: a new copy is written under a reserved, unique name beside its destination,
//! synced, then renamed over it. Until the rename the old file stays whole, so a Stop, a crash
//! or an unplugged phone can never leave a half-written file under a real name.
//!
//! Every staging name starts with [`PREFIX`] and ends with [`SUFFIX`]; [`is_staging`] tells
//! them apart from a phone's own files, including a phone file that happens to end in `.part`.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Start of every staging file name.
pub const PREFIX: &str = ".phone-backup-";
/// End of every staging file name.
pub const SUFFIX: &str = ".part";

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// True for a name this app gives its own unfinished copies. Walks skip these; a phone file
/// named `photo.jpg.part` is not one.
pub fn is_staging(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with(PREFIX) && lower.ends_with(SUFFIX)
}

/// Creates a new, empty file with a staging name in `dest`'s folder and returns its path: a name
/// no other file had, owned by the caller from then on. A file renamed onto it is hidden from
/// every walk and replaces nothing but the empty file.
pub fn reserve(dest: &Path) -> io::Result<PathBuf> {
    reserve_beside(dest).map(|(path, _)| path)
}

fn reserve_beside(dest: &Path) -> io::Result<(PathBuf, File)> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    for _ in 0..128 {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let part = parent.join(format!("{PREFIX}{}-{id}{SUFFIX}", std::process::id()));
        match File::create_new(&part) {
            Ok(file) => return Ok((part, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Could not reserve a unique staging file",
    ))
}

/// A reserved staging file beside `dest`. Write to [`Staged::path`] (or to [`Staged::file`]),
/// then call [`Staged::commit`]. Dropping it without a commit removes the staging file and
/// leaves `dest` as it was.
#[derive(Debug)]
pub struct Staged {
    part: PathBuf,
    dest: PathBuf,
    file: Option<File>,
}

impl Staged {
    /// Reserves a new, empty staging file in `dest`'s folder. The name is unique for this
    /// process and is never one that already exists, so another writer's file is never reused.
    pub fn new(dest: &Path) -> io::Result<Self> {
        let (part, file) = reserve_beside(dest)?;
        Ok(Self {
            part,
            dest: dest.to_path_buf(),
            file: Some(file),
        })
    }

    /// Where to write the new copy, for tools such as `adb pull` that write by path.
    pub fn path(&self) -> &Path {
        &self.part
    }

    /// The open staging file, for writing in this process.
    pub fn file(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            self.file = Some(fs::OpenOptions::new().write(true).open(&self.part)?);
        }
        Ok(self.file.as_mut().expect("opened above"))
    }

    /// Syncs the new copy to disk and renames it over the destination, replacing any old file.
    /// On error the destination is unchanged and the staging file is removed.
    pub fn commit(mut self) -> io::Result<()> {
        let result = self
            .sync()
            .and_then(|()| fs::rename(&self.part, &self.dest));
        if result.is_err() {
            self.file = None;
            let _ = fs::remove_file(&self.part);
        }
        // Renamed or removed: nothing left for Drop.
        self.part = PathBuf::new();
        result
    }

    /// Syncs the staging file, opening it first when an outside tool wrote it by path.
    fn sync(&mut self) -> io::Result<()> {
        match self.file.take() {
            Some(file) => file.sync_all(),
            // Writing access is needed to flush on Windows.
            None => fs::OpenOptions::new()
                .write(true)
                .open(&self.part)?
                .sync_all(),
        }
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.part.as_os_str().is_empty() {
            self.file = None;
            let _ = fs::remove_file(&self.part);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn tells_staging_names_from_phone_files() {
        assert!(is_staging(".phone-backup-12-0.part"));
        assert!(is_staging(".Phone-Backup-12-0.PART"));
        assert!(!is_staging("photo.jpg.part"));
        assert!(!is_staging(".phone-backup-notes.txt"));
        assert!(!is_staging("checksums.sha256.part"));
    }

    #[test]
    fn commit_replaces_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.txt");
        fs::write(&dest, "old").unwrap();
        let mut staged = Staged::new(&dest).unwrap();
        staged.file().unwrap().write_all(b"new").unwrap();
        staged.commit().unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "new");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_copy_written_by_path_is_committed() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.txt");
        let staged = Staged::new(&dest).unwrap();
        fs::write(staged.path(), "pulled").unwrap();
        staged.commit().unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "pulled");
    }

    #[test]
    fn dropping_without_commit_keeps_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.txt");
        fs::write(&dest, "old").unwrap();
        {
            let staged = Staged::new(&dest).unwrap();
            fs::write(staged.path(), "half").unwrap();
        }
        assert_eq!(fs::read_to_string(&dest).unwrap(), "old");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn never_reuses_an_existing_name() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.txt");
        let first = Staged::new(&dest).unwrap();
        let second = Staged::new(&dest).unwrap();
        assert_ne!(first.path(), second.path());
    }
}
