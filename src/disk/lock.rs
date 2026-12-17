//! A lock on one backup folder, so two computers (or two copies of the app) never write into the
//! same backup at once: a second run would clean up the first one's unfinished copies and
//! replace files under it. The lock is a small file in the folder, made only when none is there,
//! that names the process and computer holding it. Its staging name keeps it out of every walk,
//! list and archive of the backup.

use super::staging::{reserve, reserve_beside, staging_path};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// After this long a lock of another computer counts as left by a run that ended without
/// removing it: the computer crashed or lost the drive. A lock of this computer counts as left
/// as soon as its process has ended.
const LOCK_KEPT: Duration = Duration::from_secs(24 * 60 * 60);

/// What a lock file says about the run that holds it.
#[derive(Debug, PartialEq)]
struct Holder {
    pid: u32,
    computer: String,
    /// Unix seconds when it was taken.
    since: u64,
}

impl Holder {
    fn me() -> Holder {
        Holder {
            pid: std::process::id(),
            computer: computer_name(),
            since: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        }
    }

    /// A run that has not said who it is yet.
    fn unknown() -> Holder {
        Holder {
            pid: 0,
            computer: String::new(),
            since: 0,
        }
    }

    fn text(&self) -> String {
        format!(
            "Phone Backup is using this backup folder.\npid {}\ncomputer {}\nsince {}\n",
            self.pid, self.computer, self.since
        )
    }

    fn read(text: &str) -> Option<Holder> {
        let field = |name: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
                .map(str::trim)
        };
        Some(Holder {
            pid: field("pid")?.parse().ok()?,
            computer: field("computer")?.to_string(),
            since: field("since")?.parse().ok()?,
        })
    }

    fn here(&self) -> bool {
        self.computer.eq_ignore_ascii_case(&computer_name())
    }

    /// True when the run that took the lock has ended without removing it.
    fn ended(&self, now: u64) -> bool {
        let old = now.saturating_sub(self.since) >= LOCK_KEPT.as_secs();
        old || (self.here() && !super::process_alive(self.pid))
    }
}

/// The name of this computer, as Windows gives it; "" when it does not say.
pub(crate) fn computer_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .or_else(|_| fs::read_to_string("/proc/sys/kernel/hostname"))
        .map(|n| n.trim().to_string())
        .unwrap_or_default()
}

/// The lock file of the backup folder `root`.
fn lock_path(root: &Path) -> PathBuf {
    staging_path(root, "lock")
}

/// A backup folder this run holds; the lock goes when it is dropped.
#[derive(Debug)]
#[must_use = "the folder is unlocked as soon as this is dropped"]
pub struct BackupLock {
    path: PathBuf,
    /// False when this process held the lock already: the first holder removes it.
    own: bool,
}

/// Locks the backup folder `root` for this run, making the folder when it is not there yet. Err,
/// with what to do, while another run holds it. A lock left by a run that ended without
/// removing it is taken over, and so is one this process holds already.
pub fn lock_backup(root: &Path) -> Result<BackupLock, String> {
    let cannot = |e: io::Error| {
        format!(
            "Cannot use {}: {e}. Close any program using it, then press Try again.",
            root.display()
        )
    };
    fs::create_dir_all(root).map_err(cannot)?;
    let path = lock_path(root);
    let me = Holder::me();
    // A few tries: another run may take or remove the lock between two steps.
    for _ in 0..5 {
        match make_whole(&path, &me.text()) {
            Ok(()) => return Ok(BackupLock { path, own: true }),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(cannot(e)),
        }
        let held = match fs::read_to_string(&path) {
            // Being written by a run on a drive that cannot link files (see `make_whole`).
            Ok(text) if text.is_empty() && just_made(&path) => {
                return Err(in_use(root, &path, &Holder::unknown()));
            }
            Ok(text) => Holder::read(&text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(cannot(e)),
        };
        match held {
            Some(h) if h.pid == me.pid && h.here() => return Ok(BackupLock { path, own: false }),
            Some(h) if !h.ended(me.since) => return Err(in_use(root, &path, &h)),
            // Ended, or not a lock this app wrote whole: a crash cut it short.
            _ => take_over(&path).map_err(cannot)?,
        }
    }
    Err(cannot(io::Error::other("its lock kept changing")))
}

/// Makes the lock file `path` holding `text`, whole from the moment it has its name: it is
/// written under a name of its own first, then linked to `path`, which fails `AlreadyExists`
/// when a lock is there. A drive that cannot link files (FAT, exFAT) gets it made, then
/// written: for that moment it is empty, which [`just_made`] tells apart from a lock left
/// empty by a crash.
fn make_whole(path: &Path, text: &str) -> io::Result<()> {
    let (aside, mut file) = reserve_beside(path)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    let linked = written.and_then(|()| fs::hard_link(&aside, path));
    let _ = fs::remove_file(&aside);
    match linked {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists && !path.exists() => {
            let mut file = File::create_new(path)?;
            let written = file
                .write_all(text.as_bytes())
                .and_then(|()| file.sync_all());
            if written.is_err() {
                drop(file);
                let _ = fs::remove_file(path);
            }
            written
        }
        linked => linked,
    }
}

/// True when the file at `path` changed less than a minute ago: an empty lock that new is
/// still being written.
fn just_made(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .is_ok_and(|t| {
            t.elapsed()
                .map_or(true, |age| age < Duration::from_secs(60))
        })
}

/// Removes a lock left by a run that ended. It is first renamed to a name of this run's own, so
/// two runs taking it over at once never remove the lock the other has just made.
fn take_over(path: &Path) -> io::Result<()> {
    let aside = reserve(path)?;
    let moved = fs::rename(path, &aside);
    let _ = fs::remove_file(&aside);
    match moved {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The problem when another run holds the backup folder `root`.
fn in_use(root: &Path, lock: &Path, h: &Holder) -> String {
    let who = if h.pid == 0 {
        "Phone Backup is starting to use".to_string()
    } else if h.here() {
        "Phone Backup is already using".to_string()
    } else if h.computer.is_empty() {
        "Phone Backup on another computer is using".to_string()
    } else {
        format!("Phone Backup on the computer {} is using", h.computer)
    };
    format!(
        "{who} the backup folder {}. Wait until it has finished, then press Try again. If it is not running, delete {} and try again.",
        root.display(),
        lock.display()
    )
}

impl BackupLock {
    /// The locked folder was renamed to `root`, and its lock went with it.
    pub fn moved_to(&mut self, root: &Path) {
        self.path = lock_path(root);
    }
}

impl Drop for BackupLock {
    fn drop(&mut self) {
        // Only a lock that still names this run: one taken over as left behind is another's.
        let mine = fs::read_to_string(&self.path)
            .ok()
            .and_then(|t| Holder::read(&t))
            .is_some_and(|h| h.pid == std::process::id() && h.here());
        if self.own && mine {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> u64 {
        Holder::me().since
    }

    #[test]
    fn a_lock_reads_back_as_it_was_written() {
        let me = Holder::me();

        assert_eq!(Holder::read(&me.text()), Some(me));
        assert_eq!(Holder::read("pid 12\ncomputer A"), None);
    }

    #[test]
    fn a_folder_is_locked_once_and_free_again_after() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel_1");

        let lock = lock_backup(&root).unwrap();
        let again = lock_backup(&root).unwrap();

        assert!(lock_path(&root).exists());
        drop(again);
        assert!(lock_path(&root).exists(), "the first holder keeps it");
        drop(lock);
        assert!(!lock_path(&root).exists());
    }

    #[test]
    fn a_lock_of_another_computer_ends_only_after_a_day() {
        let other = |ago: u64| Holder {
            pid: 1,
            computer: "OTHER-PC-0".into(),
            since: now() - ago,
        };

        assert!(!other(60).ended(now()));
        assert!(other(2 * 86_400).ended(now()));
    }

    #[test]
    fn a_lock_of_a_process_here_that_ended_is_left_behind() {
        let gone = Holder {
            pid: 999_999,
            ..Holder::me()
        };

        assert!(gone.ended(now()));
        assert!(!Holder::me().ended(now()));
    }

    /// Two runs taking the lock at the same moment: exactly one holds it. Here both are this
    /// process, so the other finds it held by itself and does not own it.
    #[test]
    fn two_threads_taking_the_lock_at_once_give_it_one_owner() {
        for _ in 0..200 {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let start = std::sync::Barrier::new(2);
            let owners = std::thread::scope(|s| {
                let take = || {
                    start.wait();
                    lock_backup(root)
                };
                let (a, b) = (s.spawn(take), s.spawn(take));
                [a.join().unwrap(), b.join().unwrap()]
            });
            let owned = owners
                .iter()
                .filter(|o| o.as_ref().is_ok_and(|l| l.own))
                .count();
            assert_eq!(owned, 1, "{owners:?}");
        }
    }

    #[test]
    fn an_empty_lock_made_a_moment_ago_counts_as_held() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(lock_path(dir.path()), "").unwrap();

        let refused = lock_backup(dir.path()).unwrap_err();

        assert!(refused.contains("starting to use"), "{refused}");
        assert_eq!(fs::read(lock_path(dir.path())).unwrap(), b"");
    }

    #[test]
    fn a_damaged_lock_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(lock_path(dir.path()), "pid 1\ncomp").unwrap();

        let lock = lock_backup(dir.path()).unwrap();

        let held = Holder::read(&fs::read_to_string(lock_path(dir.path())).unwrap()).unwrap();
        assert_eq!(held.pid, std::process::id());
        drop(lock);
        let left: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
    }
}
