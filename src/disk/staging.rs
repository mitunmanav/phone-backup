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

/// The process `pid` that is writing a copy, from the name [`Staged`] gives it,
/// `.phone-backup-<pid>-<n>.part`, or the name `write_whole` gives it,
/// `.phone-backup-write-<pid>-<n>.part`. None for any other name.
fn staged_by(name: &str) -> Option<u32> {
    let middle = name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
    let middle = middle.strip_prefix("write-").unwrap_or(middle);
    let (pid, n) = middle.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(pid) && digits(n)).then(|| pid.parse().ok())?
}

/// Removes the copies other runs left half written under `root`: files named as [`Staged`] or
/// `write_whole` name them, by another process that is no longer running, so it was killed or
/// crashed. A copy of a process still running is left alone. Links are never followed, and
/// other staging folders (a pull or an unpack under way) are left alone. Returns the files that
/// could not be removed.
pub fn remove_stale_staging(root: &Path) -> Vec<PathBuf> {
    let me = std::process::id();
    let mut left = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // DirEntry::file_type does not follow links.
            match entry.file_type() {
                Ok(t) if t.is_dir() && !is_staging(&name) => todo.push(entry.path()),
                Ok(t)
                    if t.is_file()
                        && staged_by(&name)
                            .is_some_and(|pid| pid != me && !super::process_alive(pid))
                        && fs::remove_file(entry.path()).is_err() =>
                {
                    left.push(entry.path());
                }
                _ => {}
            }
        }
    }
    left
}

/// The problem to report when [`remove_stale_staging`] could not remove `left`, if any.
pub fn stale_staging_note(left: &[PathBuf]) -> Option<String> {
    let first = left.first()?;
    let (what, them) = match left.len() {
        1 => ("1 copy".to_string(), "it"),
        n => (format!("{} copies", crate::words::count(n)), "them"),
    };
    Some(format!(
        "{what} that an earlier run left half written could not be removed, for example {}. Close any program using {them}; the next run removes {them}.",
        first.display()
    ))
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
        let file = match self.file.take() {
            Some(file) => file,
            None => fs::OpenOptions::new().write(true).open(&self.part)?,
        };
        Ok(self.file.insert(file))
    }

    /// Syncs the new copy to disk and renames it over the destination, replacing any old file.
    /// On error the destination is unchanged and the staging file is removed.
    pub fn commit(mut self) -> io::Result<()> {
        let result = self
            .sync()
            .and_then(|()| rename_patiently(&self.part, &self.dest));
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

/// Renames `from` over `to`, trying again for about a second while another program holds
/// either file open, as antivirus does for a moment when it scans a new or replaced file.
pub fn rename_patiently(from: &Path, to: &Path) -> io::Result<()> {
    patiently(std::time::Duration::from_millis(100), || {
        fs::rename(from, to)
    })
}

/// Runs `step` again, `wait` apart and up to ten more times, while another program holds a
/// file it needs.
fn patiently<T>(
    wait: std::time::Duration,
    mut step: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let mut tries = 0;
    loop {
        match step() {
            Err(e) if held(&e) && tries < 10 => {
                tries += 1;
                std::thread::sleep(wait);
            }
            done => return done,
        }
    }
}

/// True for the errors Windows gives when another program has a file open: access denied, a
/// sharing violation or a lock violation.
fn held(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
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

    /// On Windows, a sharing violation (error 32) is what a scanner holding the file gives.
    #[cfg(windows)]
    #[test]
    fn a_file_held_for_a_moment_is_tried_again() {
        let mut held_for = 3;
        let done = patiently(std::time::Duration::ZERO, || match held_for {
            0 => Ok("moved"),
            _ => {
                held_for -= 1;
                Err(io::Error::from_raw_os_error(32))
            }
        });
        assert_eq!(done.unwrap(), "moved");
    }

    #[test]
    fn a_file_still_held_or_missing_is_an_error() {
        let mut tries = 0;
        let held = patiently(std::time::Duration::ZERO, || -> io::Result<()> {
            tries += 1;
            Err(io::Error::from_raw_os_error(if cfg!(windows) {
                32
            } else {
                13
            }))
        });
        assert!(held.is_err());
        assert_eq!(tries, if cfg!(windows) { 11 } else { 1 });

        let mut tries = 0;
        let missing = patiently(std::time::Duration::ZERO, || -> io::Result<()> {
            tries += 1;
            Err(io::ErrorKind::NotFound.into())
        });
        assert!(missing.is_err());
        assert_eq!(tries, 1);
    }

    #[test]
    fn tells_staging_names_from_phone_files() {
        assert!(is_staging(".phone-backup-12-0.part"));
        assert!(is_staging(".Phone-Backup-12-0.PART"));
        assert!(!is_staging("photo.jpg.part"));
        assert!(!is_staging(".phone-backup-notes.txt"));
        assert!(!is_staging("checksums.sha256.part"));
    }

    #[test]
    fn only_half_copies_of_other_runs_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir_all(at("files/DCIM")).unwrap();
        fs::create_dir_all(at(".phone-backup-pulling.part")).unwrap();
        let mine = Staged::new(&at("files/DCIM/b.jpg")).unwrap();
        let kept = [
            "files/DCIM/a.jpg",
            "files/DCIM/a.jpg.part",
            ".phone-backup-restoring.part",
            ".phone-backup-pulling.part/.phone-backup-999999-2.part",
            "files/DCIM/.phone-backup-notes-1.part",
        ];
        for name in kept
            .iter()
            .chain(&["files/DCIM/.phone-backup-999999-0.part"])
        {
            fs::write(at(name), "x").unwrap();
        }

        let left = remove_stale_staging(dir.path());

        assert!(left.is_empty(), "{left:?}");
        assert!(!at("files/DCIM/.phone-backup-999999-0.part").exists());
        assert!(kept.iter().all(|name| at(name).exists()));
        assert!(mine.path().exists());
    }

    #[test]
    fn a_copy_of_a_process_still_running_stays_and_old_whole_writes_go() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        // Another process that runs until its input closes.
        let mut other = std::process::Command::new(if cfg!(windows) { "cmd" } else { "cat" })
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let live = [
            format!(".phone-backup-{}-0.part", other.id()),
            format!(".phone-backup-write-{}-0.part", other.id()),
        ];
        let dead = ".phone-backup-write-999999-3.part";
        for name in live.iter().map(String::as_str).chain([dead]) {
            fs::write(at(name), "x").unwrap();
        }

        let left = remove_stale_staging(dir.path());
        let _ = other.kill();
        let _ = other.wait();

        assert!(left.is_empty(), "{left:?}");
        assert!(live.iter().all(|name| at(name).exists()));
        assert!(!at(dead).exists());
    }

    #[test]
    fn half_copies_that_stayed_are_named() {
        let left = [PathBuf::from("files/.phone-backup-9-0.part")];

        let note = stale_staging_note(&left).unwrap();

        assert!(
            note.starts_with("1 copy that an earlier run left half written could not be removed, for example files/.phone-backup-9-0.part."),
            "{note}"
        );
        assert_eq!(stale_staging_note(&[]), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_folder_is_never_followed() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let theirs = outside.path().join(".phone-backup-999999-0.part");
        fs::write(&theirs, "x").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("files")).unwrap();

        remove_stale_staging(dir.path());

        assert!(theirs.exists());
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

    /// As when antivirus scans the old file the moment the new one is to replace it.
    #[cfg(windows)]
    #[test]
    fn commit_waits_for_a_file_held_open_for_a_moment() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.txt");
        fs::write(&dest, "old").unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&dest)
            .unwrap();
        let staged = Staged::new(&dest).unwrap();
        fs::write(staged.path(), "new").unwrap();
        let scan = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(held);
        });

        let done = staged.commit();
        scan.join().unwrap();

        done.unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "new");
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
