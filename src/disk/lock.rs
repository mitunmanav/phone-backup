//! A lock on one backup folder, so two computers (or two copies of the app) never write into the
//! same backup at once: a second run would clean up the first one's unfinished copies and
//! replace files under it. The lock is a small file in the folder, made only when none is there,
//! that names the process and computer holding it. Its staging name keeps it out of every walk,
//! list and archive of the backup.

use super::staging::{reserve, staging_path};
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
fn computer_name() -> String {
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

/// Makes the backup folder `root` when it is not there yet. Off Windows it is for this user
/// alone: there a backup on a second internal drive can otherwise be read by every account on
/// the computer. A backup folder made before this is closed to others too, where the drive
/// allows it (FAT32 and exFAT drives do not keep who may read what); a link is left alone.
fn make_backup_folder(root: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        if let Some(parent) = root.parent() {
            fs::create_dir_all(parent)?;
        }
        match fs::DirBuilder::new().mode(0o700).create(root) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            made => made?,
        }
        let there = fs::symlink_metadata(root)?;
        if there.is_dir() && there.mode() & 0o077 != 0 {
            let _ = fs::set_permissions(root, fs::Permissions::from_mode(there.mode() & 0o700));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    fs::create_dir_all(root)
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
    make_backup_folder(root).map_err(cannot)?;
    let path = lock_path(root);
    let me = Holder::me();
    // A few tries: another run may take or remove the lock between two steps.
    for _ in 0..5 {
        match File::create_new(&path) {
            Ok(mut file) => {
                let written = file
                    .write_all(me.text().as_bytes())
                    .and_then(|()| file.sync_all());
                if let Err(e) = written {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(cannot(e));
                }
                return Ok(BackupLock { path, own: true });
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(cannot(e)),
        }
        let held = match fs::read_to_string(&path) {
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
    let who = if h.here() {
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

    #[cfg(unix)]
    #[test]
    fn a_backup_folder_is_made_for_this_user_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mode = |p: &Path| fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777;
        let root = dir.path().join("Backups").join("Pixel_1");

        drop(lock_backup(&root).unwrap());
        assert_eq!(mode(&root), 0o700);

        // One made before, open to everyone, is closed to others.
        let older = dir.path().join("Pixel_2");
        fs::create_dir(&older).unwrap();
        fs::set_permissions(&older, fs::Permissions::from_mode(0o755)).unwrap();
        drop(lock_backup(&older).unwrap());
        assert_eq!(mode(&older), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn a_backup_folder_that_is_a_link_leaves_its_target_as_it_was() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, target) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::set_permissions(target.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let link = dir.path().join("Pixel_1");
        std::os::unix::fs::symlink(target.path(), &link).unwrap();

        make_backup_folder(&link).unwrap();

        let mode = fs::metadata(target.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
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
