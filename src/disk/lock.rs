//! A lock on one backup folder, so two computers (or two copies of the app) never write into the
//! same backup at once: a second run would clean up the first one's unfinished copies and
//! replace files under it. The lock is a small file in the folder, made only when none is there,
//! that names the process and computer holding it. Its staging name keeps it out of every walk,
//! list and archive of the backup.

use super::staging::{count_open, patiently, reserve, reserve_beside, staging_path};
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
    /// The computer's machine ID ([`machine_id`]); "" in a lock that names none, as one written
    /// on Windows or by an older version.
    machine: String,
}

impl Holder {
    fn me() -> Holder {
        Holder {
            pid: std::process::id(),
            computer: computer_name(),
            since: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            machine: machine_id(),
        }
    }

    /// A run that has not said who it is yet.
    fn unknown() -> Holder {
        Holder {
            pid: 0,
            computer: String::new(),
            since: 0,
            machine: String::new(),
        }
    }

    /// The lock's text. The machine ID goes on a line of its own after the others, only when
    /// there is one: older versions read the lines they know and pass over it.
    fn text(&self) -> String {
        let mut text = format!(
            "Phone Backup is using this backup folder.\npid {}\ncomputer {}\nsince {}\n",
            self.pid, self.computer, self.since
        );
        if !self.machine.is_empty() {
            text.push_str(&format!("machine {}\n", self.machine));
        }
        text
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
            machine: field("machine").unwrap_or_default().to_string(),
        })
    }

    fn here(&self) -> bool {
        self.here_on(&computer_name(), &machine_id())
    }

    /// True when the lock was taken on the computer named `name` whose machine ID is `machine`.
    /// When the lock and this computer both have a machine ID, it decides: a computer's name
    /// can change (a laptop given another by its network) and two computers can share one (many
    /// Linux systems are named after themselves). Otherwise the names do.
    fn here_on(&self, name: &str, machine: &str) -> bool {
        match self.machine.is_empty() || machine.is_empty() {
            true => self.computer.eq_ignore_ascii_case(name),
            false => self.machine == machine,
        }
    }

    /// True when the run that took the lock has ended without removing it.
    fn ended(&self, now: u64) -> bool {
        let old = now.saturating_sub(self.since) >= LOCK_KEPT.as_secs();
        old || (self.here() && !super::process_alive(self.pid))
    }
}

/// The name of this computer, as Windows gives it; "" when it does not say. Read once for the
/// whole run: on Linux the name can change while the app runs, and this run's own locks must
/// still read as its own.
pub(crate) fn computer_name() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .or_else(|_| fs::read_to_string("/proc/sys/kernel/hostname"))
            .map(|n| n.trim().to_string())
            .unwrap_or_default()
    })
    .clone()
}

/// The ID Linux gives this installation of the system (/etc/machine-id, or the copy D-Bus kept
/// before systemd), which stays the same when the computer's name changes; "" when there is
/// none, as on Windows. Read once for the whole run.
fn machine_id() -> String {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        if !cfg!(target_os = "linux") {
            return String::new();
        }
        ["/etc/machine-id", "/var/lib/dbus/machine-id"]
            .iter()
            .filter_map(|p| fs::read_to_string(p).ok())
            .map(|id| id.trim().to_ascii_lowercase())
            .find(|id| is_machine_id(id))
            .unwrap_or_default()
    })
    .clone()
}

/// True for a machine ID as machine-id(5) describes it: 32 hexadecimal letters, not all zeros.
fn is_machine_id(id: &str) -> bool {
    id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit()) && id.contains(|c| c != '0')
}

/// The lock file of the backup folder `root`.
fn lock_path(root: &Path) -> PathBuf {
    staging_path(root, "lock")
}

/// A backup folder this run holds; the lock goes when the last of this run's holds on it is
/// dropped.
#[derive(Debug)]
#[must_use = "the folder is unlocked as soon as this is dropped"]
pub struct BackupLock {
    path: PathBuf,
    /// The lock file's path, as Windows names it: its count of holds in [`HELD`].
    key: PathBuf,
}

/// What jobs of this run have on each lock file this run made.
static HELD: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Held>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// The holds of this run's jobs on one backup folder.
#[derive(Default)]
struct Held {
    holds: usize,
    /// Called with the folder just before its lock goes ([`at_unlock`]).
    at_end: Option<fn(&Path)>,
}

/// What [`at_unlock`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AtUnlock {
    /// No job of this run holds the folder, so nothing will be called.
    NotHeld,
    /// It will be called; nothing was asked for since the folder was locked.
    First,
    /// It will be called, as was asked before.
    Again,
}

/// Has `end` called with the backup folder `root` when the last hold of this run's jobs on it is
/// dropped, just before its lock goes, so no other run is in the folder yet. Not when the lock
/// was lost to another run. One call for each folder, however often it is asked for. `end` must
/// not lock a folder.
pub(crate) fn at_unlock(root: &Path, end: fn(&Path)) -> AtUnlock {
    let key = fs::canonicalize(root).map_or_else(|_| lock_path(root), |r| lock_path(&r));
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    match held.get_mut(&key).map(|h| h.at_end.replace(end)) {
        None => AtUnlock::NotHeld,
        Some(None) => AtUnlock::First,
        Some(Some(_)) => AtUnlock::Again,
    }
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
/// removing it is taken over. A job of this run may take a folder another job of this run
/// holds: the lock then stays until both are done.
pub fn lock_backup(root: &Path) -> Result<BackupLock, String> {
    let cannot = |e: io::Error| {
        format!(
            "Cannot use {}: {e}. Close any program using it, then press Try again.",
            root.display()
        )
    };
    make_backup_folder(root).map_err(cannot)?;
    let path = lock_path(root);
    // The folder as Windows names it, so one folder named two ways counts as one.
    let key = fs::canonicalize(root).map_or_else(|_| path.clone(), |r| lock_path(&r));
    let me = Holder::me();
    // Held while the lock is looked at and made, so two jobs of this run take turns.
    let mut held_here = HELD.lock().unwrap_or_else(|e| e.into_inner());
    // A few tries: another run may take or remove the lock between two steps.
    for _ in 0..5 {
        // Read before anything is written: a folder this run holds already only counts one more.
        let held = match fs::read_to_string(&path) {
            // Being written by a run on a drive that cannot link files (see `make_whole`).
            Ok(text) if text.is_empty() && just_made(&path) => {
                return Err(in_use(root, &path, &Holder::unknown()));
            }
            Ok(text) => Some(Holder::read(&text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(cannot(e)),
        };
        match held {
            None => {}
            Some(Some(h)) if h.pid == me.pid && h.here() => match held_here.get_mut(&key) {
                Some(held) => {
                    held.holds = held.holds.saturating_add(1);
                    return Ok(BackupLock { path, key });
                }
                // Left by an earlier process that had this number: no job here holds it.
                None => take_over(&path).map_err(cannot)?,
            },
            Some(Some(h)) if !h.ended(me.since) => return Err(in_use(root, &path, &h)),
            // Ended, or not a lock this app wrote whole: a crash cut it short.
            _ => take_over(&path).map_err(cannot)?,
        }
        match make_whole(&path, &me.text()) {
            Ok(()) => {
                // Counted with the jobs that held it before its file was deleted from outside:
                // the lock stays until the last of them is done.
                let held = held_here.entry(key.clone()).or_default();
                held.holds = held.holds.saturating_add(1);
                return Ok(BackupLock { path, key });
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(cannot(e)),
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
    count_open(path);
    let (aside, mut file, _in_use) = reserve_beside(path)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    let linked = written.and_then(|()| fs::hard_link(&aside, path));
    // A virus scanner may hold the new file for a moment while it looks at it.
    let _ = patiently(Duration::from_millis(50), || fs::remove_file(&aside));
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
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        self.path = lock_path(root);
        let key = fs::canonicalize(root).map_or_else(|_| self.path.clone(), |r| lock_path(&r));
        if let Some(holds) = held.remove(&self.key) {
            held.insert(key.clone(), holds);
        }
        self.key = key;
    }
}

impl Drop for BackupLock {
    fn drop(&mut self) {
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        let ended = match held.get_mut(&self.key) {
            Some(h) if h.holds > 1 => {
                h.holds = h.holds.saturating_sub(1);
                None
            }
            Some(_) => held.remove(&self.key),
            None => None,
        };
        let last = ended.is_some();
        // Only a lock that still names this run: one taken over as left behind is another's.
        let mine = || {
            fs::read_to_string(&self.path)
                .ok()
                .and_then(|t| Holder::read(&t))
                .is_some_and(|h| h.pid == std::process::id() && h.here())
        };
        if last && mine() {
            if let (Some(end), Some(root)) = (ended.and_then(|h| h.at_end), self.path.parent()) {
                end(root);
            }
            let _ = fs::remove_file(&self.path);
        }
        // Linux keeps writes to a USB drive in memory for a while: once no job uses the backup,
        // its drive writes everything out, so a drive pulled out after Done holds the whole job.
        #[cfg(target_os = "linux")]
        if last {
            let _ = super::flush_drive(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::staging::opened_under;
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

    /// A lock names the machine ID when there is one, and a lock without one, written on
    /// Windows or by an older version, still reads.
    #[test]
    fn a_lock_without_a_machine_id_still_reads() {
        let old = "Phone Backup is using this backup folder.\npid 12\ncomputer A\nsince 3\n";
        let held = Holder::read(old).unwrap();
        assert_eq!((held.pid, held.since), (12, 3));
        assert_eq!((held.computer.as_str(), held.machine.as_str()), ("A", ""));
        assert_eq!(held.text(), old);

        let id = "0123456789abcdef0123456789abcdef";
        let named = Holder {
            machine: id.into(),
            ..held
        };
        assert!(named.text().starts_with(old), "{}", named.text());
        assert_eq!(Holder::read(&named.text()), Some(named));
    }

    /// The machine ID tells this computer apart when both sides have one, whatever the names
    /// say; without one on either side, the names do.
    #[test]
    fn a_lock_is_this_computers_by_its_machine_id_before_its_name() {
        let (mine, other) = (
            "0123456789abcdef0123456789abcdef",
            "fedcba9876543210fedcba9876543210",
        );
        let lock = |computer: &str, machine: &str| Holder {
            pid: 1,
            computer: computer.into(),
            since: 0,
            machine: machine.into(),
        };

        // Renamed since the lock was taken: still this computer.
        assert!(lock("laptop-old", mine).here_on("laptop-new", mine));
        // Two computers of one name: not this one.
        assert!(!lock("ubuntu", other).here_on("ubuntu", mine));
        // A lock written on Windows or by an older version, or a computer without an ID.
        assert!(lock("OFFICE-PC", "").here_on("office-pc", mine));
        assert!(!lock("OFFICE-PC", "").here_on("HOME-PC", mine));
        assert!(lock("laptop", other).here_on("laptop", ""));
    }

    #[test]
    fn only_a_machine_id_as_the_system_writes_it_counts() {
        assert!(is_machine_id("0123456789abcdef0123456789abcdef"));
        for not in [
            "",
            "uninitialized",
            &"0".repeat(32),
            &"g".repeat(32),
            &"a".repeat(31),
        ] {
            assert!(!is_machine_id(not), "{not}");
        }
        assert_eq!(computer_name(), computer_name());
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
            machine: String::new(),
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

    /// Two jobs of this run taking the lock at the same moment: one makes it, the other counts
    /// as a second hold on it, so neither takes it over from the other.
    #[test]
    fn two_threads_taking_the_lock_at_once_hold_it_together() {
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
            let holds = |l: &BackupLock| HELD.lock().unwrap().get(&l.key).map(|h| h.holds);
            let [Ok(a), Ok(b)] = &owners else {
                panic!("{owners:?}")
            };
            assert_eq!((holds(a), holds(b)), (Some(2), Some(2)));
        }
    }

    /// Two jobs of this run on one folder: the lock stays until the last of them ends, whichever
    /// took it first.
    #[test]
    fn the_lock_stays_while_any_job_of_this_run_holds_it() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock_backup(dir.path()).unwrap();
        let second = lock_backup(dir.path()).unwrap();

        drop(first);
        assert!(lock_path(dir.path()).exists());
        drop(second);
        assert!(!lock_path(dir.path()).exists());
    }

    /// Another program deletes the lock file while a job works, and a second job starts: the
    /// file is there again, and stays until both are done.
    #[test]
    fn a_lock_deleted_from_outside_is_made_again_and_still_counts_every_job() {
        for first_ends_first in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let path = lock_path(dir.path());
            let first = lock_backup(dir.path()).unwrap();
            fs::remove_file(&path).unwrap();

            let second = lock_backup(dir.path()).unwrap();

            assert!(path.exists());
            let (ends, stays) = match first_ends_first {
                true => (first, second),
                false => (second, first),
            };
            drop(ends);
            assert!(path.exists(), "a job still works in the folder");
            drop(stays);
            assert!(!path.exists());
        }
    }

    /// The lock was deleted from outside and another computer took the folder: a second job here
    /// is refused, and the first job's end leaves the other computer's lock.
    #[test]
    fn a_lock_another_run_took_after_ours_was_deleted_is_never_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = lock_path(dir.path());
        let first = lock_backup(dir.path()).unwrap();
        let other = Holder {
            computer: "OTHER-PC-0".into(),
            machine: "0123456789abcdef0123456789abcdef".into(),
            ..Holder::me()
        };
        // Told apart by name here, and by machine ID where there is one.
        fs::write(&path, other.text()).unwrap();

        let refused = lock_backup(dir.path()).unwrap_err();

        assert!(refused.contains("OTHER-PC-0"), "{refused}");
        drop(first);
        assert_eq!(fs::read_to_string(&path).unwrap(), other.text());
    }

    /// A second job of this run reads the lock, and writes nothing.
    #[test]
    fn a_second_job_of_this_run_writes_no_lock_file() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock_backup(dir.path()).unwrap();
        assert_eq!(opened_under(dir.path()), 1);

        let second = lock_backup(dir.path()).unwrap();

        assert_eq!(opened_under(dir.path()), 1);
        drop((first, second));
    }

    /// A lock naming this process that no job of this run holds was left by an earlier process
    /// that had the same number: it is taken over, and goes when this run is done with it.
    #[test]
    fn a_lock_of_an_earlier_process_with_this_number_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(lock_path(dir.path()), Holder::me().text()).unwrap();

        let lock = lock_backup(dir.path()).unwrap();
        drop(lock);

        assert!(!lock_path(dir.path()).exists());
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

    #[cfg(target_os = "linux")]
    #[test]
    fn the_drive_writes_everything_out_once_the_last_job_lets_go_of_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock_backup(dir.path()).unwrap();
        let second = lock_backup(dir.path()).unwrap();
        let before = crate::disk::drive_flushes();

        drop(second);
        assert_eq!(crate::disk::drive_flushes(), before);
        drop(first);

        assert_eq!(crate::disk::drive_flushes(), before + 1);
    }
}
