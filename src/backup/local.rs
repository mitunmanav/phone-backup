//! What the backup folder holds now, read in one walk, and whether a phone file needs copying.

use crate::backup::Job;
use crate::disk::{self, BackupRel, BackupRoot, is_fat, is_fat32, is_staging};
use crate::store::{plain_path, plain_sha256, plain_size};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The folder of a backup that holds contacts, calls, messages and the calendar.
pub(crate) const DATA: &str = "data";
/// A count said out loud while a long list is read goes up in steps of this many.
pub(crate) const COUNT_EVERY: usize = 500;
/// What a backup says while it reads what the backup folder on this computer holds.
pub(crate) const CHECKING_HERE: &str = "Checking the backup on this computer…";

/// [`CHECKING_HERE`] with the number of files found so far.
pub(crate) fn checked_here(n: usize) -> String {
    format!("{CHECKING_HERE} {}", crate::words::files(n))
}

/// The backup's own folder of older versions.
pub(crate) const HISTORY: &str = "history";
/// The pull folder as named before each program had its own; removed when a backup starts
/// (made there with `staging_path(root, "pulling")`).
#[cfg(test)]
pub(crate) const PULLING: &str = ".phone-backup-pulling.part";
/// The same folder as named by test builds before version 2; removed when a backup starts.
pub(crate) const OLD_PULLING: &str = ".pulling";
/// Start of the name of a program's own pull folder; its process id and `.part` follow.
const PULLING_OF: &str = ".phone-backup-pulling-";

/// Where this program's backup pulls files before they take their place; removed when the pull
/// ends. The process id in the name keeps apart two programs backing up into one folder, as two
/// people signed in to Windows can. A staging name, so every walk of the backup leaves it out.
pub(crate) fn pulling(root: &Path) -> PathBuf {
    disk::staging_path(root, &format!("pulling-{}", std::process::id()))
}

/// The second folder of [`pulling`]: the next batch comes from the phone into it while the batch
/// in the first takes its place, and the two take turns. Removed with it.
pub(crate) fn pulling_next(root: &Path) -> PathBuf {
    disk::staging_path(root, &format!("pulling-{}{NEXT}", std::process::id()))
}

/// Ends the name of [`pulling_next`] before `.part`.
const NEXT: &str = "-next";

/// Removes the pull folders of `root` that backups left when they crashed: those of programs no
/// longer running, both [`pulling`] and [`pulling_next`], and the ones older builds made, which
/// have no owner in their name. Another program's folders are left alone while it runs.
pub(crate) fn remove_stale_pulling(root: &Path) {
    for left in [
        disk::staging_path(root, "pulling"),
        root.at(&BackupRel::fixed(OLD_PULLING)),
    ] {
        let _ = fs::remove_dir_all(left);
    }
    let me = std::process::id();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let owner = name
            .strip_prefix(PULLING_OF)
            .and_then(|n| n.strip_suffix(".part"))
            .map(|n| n.strip_suffix(NEXT).unwrap_or(n))
            .and_then(|pid| pid.parse::<u32>().ok());
        if owner.is_some_and(|pid| pid == me || !crate::disk::process_alive(pid)) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Size and modified time (Unix seconds) of a file on this computer.
pub(crate) type Stamp = (u64, i64);

/// The bytes history keeps of an existing copy that a new one replaces: on a drive without
/// hard links (FAT, exFAT) the whole old copy, since it is kept by copying it; elsewhere a hard
/// link costs no room. A plain copy beside a sealed one is moved into history, not copied, so
/// it takes no extra room and is not counted.
pub(crate) fn kept_bytes(stamp: Option<Stamp>, fat: bool) -> Option<u64> {
    stamp.filter(|_| fat).map(|(len, _)| len)
}

/// The line for a phone file left out because the backup drive's format cannot hold files of
/// 4 GB or more.
pub(crate) fn too_big_for_fat32(name: &str) -> String {
    format!(
        "{name} was not backed up because the backup drive's format (FAT32 or older FAT) cannot hold files of 4 GB or more. Use a drive formatted as exFAT or NTFS, then back up again."
    )
}

/// The line for an app left out because one of its pieces is 4 GB or more.
pub(crate) fn app_too_big_for_fat32(name: &str) -> String {
    format!(
        "{name} was not backed up this time because one of its pieces is 4 GB or more, which the backup drive's format (FAT32 or older FAT) cannot hold. Any copy from an earlier backup stays."
    )
}

/// Every file in a backup folder with its size and time, from one walk of its folders. On
/// Windows a folder listing already holds both, so this is many times faster than asking for
/// each file. Older versions (`history`) and unfinished copies and staging folders are left
/// out; links are not followed.
#[derive(Default)]
pub(crate) struct Disk {
    pub(crate) files: HashMap<PathBuf, Stamp>,
    /// False when a folder could not be read: a file missing from `files` may still be there.
    pub(crate) complete: bool,
    /// True when the backup's drive is FAT or exFAT (see `times_differ`).
    pub(crate) fat: bool,
    /// True when it is FAT32 or FAT, which cannot hold a file of 4 GB or more.
    pub(crate) fat32: bool,
    /// True when only [`DATA`] was walked: files outside it were not looked at, so nothing is
    /// known about them.
    pub(crate) data_only: bool,
    /// The folder walked: the backup, or its [`DATA`].
    walked: PathBuf,
}

/// What one folder of a backup holds itself, as [`Disk::walk`] reads it.
#[derive(Default)]
struct Folder {
    files: Vec<(PathBuf, Stamp)>,
    /// The folders in it to read next, each with whether it is in history.
    folders: Vec<(PathBuf, bool)>,
    /// Stale copies that could not be removed.
    left: Vec<PathBuf>,
    /// False when something in it could not be read.
    complete: bool,
}

/// Reads the folder `dir`, in history when `old`, of a walk from `start`: removes stale copies
/// when `cleans`, and adds each file it lists to `seen`.
fn read_folder(
    dir: &Path,
    old: bool,
    start: &Path,
    history: &Path,
    cleans: bool,
    seen: &AtomicUsize,
) -> Folder {
    let mut out = Folder {
        complete: true,
        ..Folder::default()
    };
    // Stop may come in the middle of a level: its other folders are then not read.
    if crate::job::stopped() {
        out.complete = false;
        return out;
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        // A backup that does not exist yet holds nothing; any other error hides files.
        Err(e) => {
            out.complete = old || e.kind() == std::io::ErrorKind::NotFound && dir == start;
            return out;
        }
    };
    for entry in entries {
        let Ok(entry) = entry else {
            out.complete &= old;
            continue;
        };
        // DirEntry::file_type does not follow links, so a link is neither and is left alone.
        match entry.file_type() {
            Ok(t) if t.is_dir() => {
                let path = entry.path();
                let in_history = old || path == history;
                if !is_staging(&entry.file_name().to_string_lossy()) && (!in_history || cleans) {
                    out.folders.push((path, in_history));
                }
            }
            Ok(t) if t.is_file() => {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if cleans {
                    out.left.extend(disk::remove_if_stale(&entry, &name));
                }
                if old || is_staging(&name) {
                    continue;
                }
                match entry.metadata() {
                    Ok(meta) => {
                        out.files.push((entry.path(), stamp(&meta)));
                        seen.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(_) => out.complete = false,
                }
            }
            Ok(_) => {}
            Err(_) => out.complete &= old,
        }
    }
    out
}

impl Disk {
    pub(crate) fn read(root: &Path) -> Disk {
        Disk::walk(root, false, None, &|_| {})
    }

    /// [`Disk::read`] at the start of a backup: the same walk also removes the copies other runs
    /// left half written, as [`disk::remove_stale_staging`] does, so the folder is walked once,
    /// not twice. Their rules are the same: history is looked in for them too, but its files are
    /// not listed. Returns the copies that could not be removed too.
    pub(crate) fn read_and_clean(root: &Path, on_files: &dyn Fn(usize)) -> (Disk, Vec<PathBuf>) {
        let mut left = Vec::new();
        let disk = Disk::walk(root, false, Some(&mut left), on_files);
        (disk, left)
    }

    /// [`Disk::read`] of [`DATA`] alone.
    pub(crate) fn read_data(root: &Path) -> Disk {
        Disk::walk(root, true, None, &|_| {})
    }

    /// [`Disk::read_and_clean`] of [`DATA`] alone, for a backup that writes nothing outside it:
    /// the rest of the backup is neither read nor cleaned.
    pub(crate) fn read_and_clean_data(
        root: &Path,
        on_files: &dyn Fn(usize),
    ) -> (Disk, Vec<PathBuf>) {
        let mut left = Vec::new();
        let disk = Disk::walk(root, true, Some(&mut left), on_files);
        (disk, left)
    }

    /// False for a file outside the folder walked: the walk says nothing about it.
    pub(crate) fn covers(&self, rel: &str) -> bool {
        !self.data_only || rel.strip_prefix(DATA).is_some_and(|r| r.starts_with('/'))
    }

    /// The walk of [`Disk::read`], of [`DATA`] alone when `data_only`, removing stale copies
    /// into `clean` when it is given.
    fn walk(
        root: &Path,
        data_only: bool,
        mut clean: Option<&mut Vec<PathBuf>>,
        on_files: &dyn Fn(usize),
    ) -> Disk {
        #[cfg(test)]
        disk::count_walk();
        let start = if data_only {
            root.at(&BackupRel::fixed(DATA))
        } else {
            root.to_path_buf()
        };
        let mut disk = Disk {
            files: HashMap::new(),
            complete: true,
            fat: is_fat(root),
            fat32: is_fat32(root),
            data_only,
            walked: start.clone(),
        };
        let history = root.at(&BackupRel::fixed(HISTORY));
        // Each folder to read, and whether it is in history: walked only for stale copies. A level
        // of folders at a time, several folders at once where the drive gains from it.
        let threads = disk::walk_threads(root);
        let mut level = vec![(start.clone(), false)];
        let (seen, mut told) = (AtomicUsize::new(0), 0);
        while !level.is_empty() {
            // Stop ends a long walk; the files not yet seen are then asked about one by one.
            if crate::job::stopped() {
                disk.complete = false;
                break;
            }
            let cleans = clean.is_some();
            let read = crate::job::par_map_on(
                threads,
                &level,
                |(dir, old)| read_folder(dir, *old, &start, &history, cleans, &seen),
                &mut |_| {
                    let steps = seen.load(Ordering::Relaxed) / COUNT_EVERY;
                    if steps > told {
                        told = steps;
                        on_files(steps.saturating_mul(COUNT_EVERY));
                    }
                },
            );
            level.clear();
            for folder in read {
                disk.files.extend(folder.files);
                disk.complete &= folder.complete;
                level.extend(folder.folders);
                if let Some(left) = clean.as_deref_mut() {
                    left.extend(folder.left);
                }
            }
        }
        on_files(disk.files.len());
        disk
    }

    /// Each file's path inside `root` with `/`, without `.pbenc`: the names a phone file can take.
    pub(crate) fn plain_rels(&self, root: &Path) -> Vec<String> {
        self.files
            .keys()
            .map(|p| crate::backup::rel(root, &plain_path(p)))
            .collect()
    }

    /// The size and time of the file at `path`, or None when the backup does not have it. A file
    /// the walk does not list is asked about directly, in case its folder could not be read; a
    /// link there is not followed, as the walk follows none.
    pub(crate) fn stamp(&self, path: &Path) -> Option<Stamp> {
        match self.files.get(path) {
            Some(s) => Some(*s),
            None if self.complete && path.starts_with(&self.walked) => None,
            None => fs::symlink_metadata(path)
                .ok()
                .filter(fs::Metadata::is_file)
                .map(|m| stamp(&m)),
        }
    }

    /// `needs_copy`, answered from the walk.
    pub(crate) fn needs_copy(&self, job: &Job) -> bool {
        self.stamp(&job.local)
            .is_none_or(|s| differs(job, &s, self.fat))
    }
}

/// True when the local copy is missing or differs in size or time. A sealed copy is compared by
/// the size of the file inside it.
#[cfg(test)]
pub(crate) fn needs_copy(job: &Job) -> bool {
    fs::metadata(&job.local).map_or(true, |meta| differs(job, &stamp(&meta), is_fat(&job.local)))
}

/// Size and time of a file, with times before 1970 kept as negative seconds.
pub(crate) fn stamp(meta: &fs::Metadata) -> Stamp {
    (meta.len(), meta.modified().map_or(0, unix_seconds))
}

fn unix_seconds(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        Err(e) => i64::try_from(e.duration().as_secs())
            .unwrap_or(i64::MAX)
            .saturating_neg(),
    }
}

/// The time `secs` seconds after 1970, or before it when negative. None when this computer
/// cannot hold it, as for a broken date a phone gives: the copy then keeps its own.
pub(crate) fn system_time(secs: i64) -> Option<SystemTime> {
    let span = Duration::from_secs(secs.unsigned_abs());
    if secs >= 0 {
        UNIX_EPOCH.checked_add(span)
    } else {
        UNIX_EPOCH.checked_sub(span)
    }
}

/// 1980-01-01, the earliest time FAT and exFAT drives can store; an older phone time is saved
/// as this.
const FAT_EARLIEST: i64 = 315_532_800;

/// True when the local copy differs from the phone's file in size, or in time by more than the
/// drive explains (see `times_differ`). `fat` says the backup's drive is FAT or exFAT.
pub(crate) fn differs(job: &Job, &(len, mtime): &Stamp, fat: bool) -> bool {
    plain_size(&job.local, len) != Some(job.size) || times_differ(job.mtime, mtime, fat)
}

/// The phone's SHA-256 of each file, by phone path, from `sha256sum` output. A name `sha256sum`
/// escapes starts its line with `\` and is left out, so its file counts as not checked.
pub(crate) fn phone_sums(out: &str) -> HashMap<&str, &str> {
    out.lines()
        .filter(|l| !l.starts_with('\\'))
        .filter_map(|l| l.split_once("  "))
        .map(|(sum, path)| (path, sum))
        .collect()
}

/// The SHA-256 of the phone file kept at `local`, read from the copy on this computer (for a
/// copy sealed with the backup's password, of the file inside it), so a copy changed on the
/// drive since its checksum was saved is seen. None when it cannot be read.
pub(crate) fn backup_sum(local: &Path) -> Option<String> {
    let digest = plain_sha256(local).ok()?;
    Some(crate::password::hex(&digest))
}

/// With "Check file contents" on: true when a file the quick check would skip must be copied
/// all the same, as its SHA-256 on the phone is not the backup's, or either is not known.
pub(crate) fn contents_differ(phone: Option<&str>, backup: Option<&str>) -> bool {
    match (phone, backup) {
        (Some(p), Some(b)) => !p.eq_ignore_ascii_case(b),
        _ => true,
    }
}

/// True when a phone file's time and its copy's time differ by more than the drive explains.
/// Times may be off by up to 2 s on any drive, as a phone gives whole seconds and FAT and exFAT
/// drives store times in 2-second steps. On a FAT or exFAT drive (`fat`) they may also be off
/// by exactly one hour, as such a drive stores local time, which moves when daylight saving
/// starts or ends, and by any amount before 1980, which such a drive cannot store.
pub(crate) fn times_differ(phone: i64, copy: i64, fat: bool) -> bool {
    if !fat {
        return copy.abs_diff(phone) > 2;
    }
    let gap = copy.max(FAT_EARLIEST).abs_diff(phone.max(FAT_EARLIEST));
    gap > 2 && gap.abs_diff(3600) > 2
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A walk that could not read every folder asks about a file directly: a folder or a link
    /// in its place is no copy of it.
    #[test]
    fn a_folder_or_link_in_a_files_place_is_not_its_copy() {
        let dir = tempfile::tempdir().unwrap();
        let disk = Disk::default();
        let folder = dir.path().join("a.jpg");
        fs::create_dir(&folder).unwrap();
        assert_eq!(disk.stamp(&folder), None);
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside.jpg");
            fs::write(&outside, "four").unwrap();
            let link = dir.path().join("b.jpg");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert_eq!(disk.stamp(&link), None);
        }
    }

    /// As when two people signed in to Windows back up into one shared folder.
    #[test]
    fn pull_folders_are_named_as_older_versions_named_them() {
        let root = Path::new("root");
        assert_eq!(disk::staging_path(root, "pulling"), root.join(PULLING));
        let mine = pulling(root);
        let name = mine.file_name().unwrap().to_string_lossy();
        assert_eq!(
            name.strip_prefix(PULLING_OF),
            Some(format!("{}.part", std::process::id()).as_str())
        );
    }

    #[test]
    fn a_pull_folder_of_a_program_still_running_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Another process that runs until its input closes.
        let mut other = std::process::Command::new(if cfg!(windows) { "cmd" } else { "cat" })
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let theirs = root.join(format!(".phone-backup-pulling-{}.part", other.id()));
        let crashed = root.join(".phone-backup-pulling-999999.part");
        let crashed_next = root.join(".phone-backup-pulling-999999-next.part");
        let unnamed = [root.join(PULLING), root.join(OLD_PULLING)];
        for folder in unnamed.iter().chain([&theirs, &crashed, &crashed_next]) {
            fs::create_dir_all(folder.join("batch")).unwrap();
        }

        remove_stale_pulling(root);
        let _ = other.kill();
        let _ = other.wait();

        assert!(theirs.join("batch").exists());
        assert!(!crashed.exists());
        assert!(!crashed_next.exists());
        assert!(unnamed.iter().all(|f| !f.exists()));
        assert_ne!(pulling(root), theirs);
        assert!(is_staging(
            &pulling(root).file_name().unwrap().to_string_lossy()
        ));
    }

    #[test]
    fn a_phone_time_the_computer_cannot_hold_does_not_stop_the_backup() {
        for secs in [i64::MAX, i64::MIN] {
            let _ = system_time(secs);
        }
        // Windows keeps times in 100-nanosecond steps from 1601, which ends long before this.
        #[cfg(windows)]
        assert_eq!(system_time(i64::MAX), None);
        assert_eq!(
            system_time(-5),
            UNIX_EPOCH.checked_sub(Duration::from_secs(5))
        );
        assert_eq!(system_time(5), Some(UNIX_EPOCH + Duration::from_secs(5)));
    }

    fn job(local: &Path, size: u64, mtime: i64) -> Job {
        Job {
            remote: "/sdcard/x".into(),
            size,
            mtime,
            local: local.to_path_buf(),
        }
    }

    #[test]
    fn an_edit_one_hour_later_is_copied_on_an_ntfs_drive() {
        let t = 1_700_000_000;

        let copy = differs(&job(Path::new("files/a.jpg"), 5, t + 3600), &(5, t), false);

        assert!(copy);
    }

    #[test]
    fn the_daylight_saving_hour_is_still_ignored_on_a_fat_drive() {
        let t = 1_700_000_000;

        let copy = differs(&job(Path::new("files/a.jpg"), 5, t + 3600), &(5, t), true);

        assert!(!copy);
    }

    #[test]
    fn a_time_before_1980_counts_only_on_a_drive_that_can_keep_it() {
        assert!(!times_differ(100, FAT_EARLIEST, true));
        assert!(times_differ(100, FAT_EARLIEST, false));
        assert!(!times_differ(-5, -5, false));
    }

    #[test]
    fn times_off_by_fat_rounding_or_daylight_saving_are_the_same() {
        let at = Path::new("files/a.jpg");
        let t = 1_700_000_000;
        let cases = [
            (5, t, t + 2, false),
            (5, t, t - 2, false),
            (5, t, t + 3, true),
            (5, t, t + 3600, false),
            (5, t, t - 3601, false),
            (5, t, t + 3603, true),
            (6, t, t, true),
            // A phone time before 1980 is saved as 1980 on FAT drives, before 1970 as is.
            (5, 100, FAT_EARLIEST, false),
            (5, -5, 0, false),
            (5, -5, -5, false),
        ];
        for (local_len, phone_time, local_time, want) in cases {
            assert_eq!(
                differs(&job(at, 5, phone_time), &(local_len, local_time), true),
                want,
                "{local_len} bytes, phone {phone_time}, local {local_time}"
            );
        }
    }

    /// On a drive without hard links history copies the old copy at the job's own path, so
    /// the space check counts it; the plain copy beside a sealed one is only moved, so it is
    /// not counted; with hard links, nothing is.
    #[test]
    fn kept_bytes_counts_only_the_old_copy_at_the_jobs_path() {
        assert_eq!(kept_bytes(Some((42, 0)), true), Some(42));
        assert_eq!(kept_bytes(Some((42, 0)), false), None);
        assert_eq!(kept_bytes(None, true), None);
        assert_eq!(kept_bytes(None, false), None);
    }

    #[test]
    fn reads_times_before_1970() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.txt");
        fs::write(&path, "x").unwrap();
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(UNIX_EPOCH - Duration::from_secs(86_400))
            .unwrap();
        assert_eq!(stamp(&fs::metadata(&path).unwrap()), (1, -86_400));
    }

    #[test]
    fn one_walk_answers_like_asking_each_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/x.jpg"), "12345").unwrap();
        fs::write(root.join("top.txt"), "").unwrap();
        let disk = Disk::read(root);
        let mtime = |p: &str| stamp(&fs::metadata(root.join(p)).unwrap()).1;
        let checks = [
            job(&root.join("a/b/x.jpg"), 5, mtime("a/b/x.jpg")),
            job(&root.join("a/b/x.jpg"), 6, mtime("a/b/x.jpg")),
            job(&root.join("top.txt"), 0, mtime("top.txt")),
            job(&root.join("gone.txt"), 0, 0),
        ];
        let walked: Vec<bool> = checks.iter().map(|j| disk.needs_copy(j)).collect();
        let asked: Vec<bool> = checks.iter().map(needs_copy).collect();
        assert_eq!(walked, [false, true, false, true]);
        assert_eq!(walked, asked);
    }

    #[test]
    fn the_walk_leaves_out_history_and_unfinished_copies() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for p in [
            "files/a.jpg",
            "files/a.jpg.part",
            "files/.phone-backup-1-0.part",
            "history/run/files/a.jpg",
            ".phone-backup-pulling.part/a.jpg",
        ] {
            let path = root.join(p);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let disk = Disk::read(root);
        let mut rels = disk.plain_rels(root);
        rels.sort();
        assert_eq!(rels, ["files/a.jpg", "files/a.jpg.part"]);
        assert!(disk.complete);
    }

    #[test]
    fn a_walk_of_data_alone_lists_and_cleans_nothing_outside_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let all = [
            "data/contacts.vcf",
            "data/.phone-backup-999999-0.part",
            "files/a.jpg",
            "files/.phone-backup-999999-1.part",
            "database/x",
        ];
        for p in all {
            let path = root.join(p);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let walks = crate::disk::walks();

        let (disk, _) = Disk::read_and_clean_data(root, &|_| {});

        assert_eq!(crate::disk::walks() - walks, 1);
        assert_eq!(disk.plain_rels(root), ["data/contacts.vcf"]);
        assert!(!root.join(all[1]).exists() && root.join(all[3]).exists());
        assert!(disk.covers("data/sms.txt") && !disk.covers("database/x"));
        assert!(disk.stamp(&root.join("files/a.jpg")).is_some());
    }

    #[test]
    fn one_walk_lists_the_backup_and_removes_what_other_runs_left_half_written() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let dead = [
            "files/.phone-backup-999999-0.part",
            "history/run/files/.phone-backup-999999-1.part",
        ];
        let kept = [
            "files/a.jpg",
            "history/run/files/a.jpg",
            ".phone-backup-pulling.part/.phone-backup-999999-2.part",
        ];
        for p in dead.iter().chain(&kept) {
            let path = root.join(p);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let mine = crate::disk::Staged::new(&root.join("files/b.jpg")).unwrap();
        let walks = crate::disk::walks();

        let (disk, left) = Disk::read_and_clean(root, &|_| {});

        assert_eq!(crate::disk::walks() - walks, 1);
        assert!(left.is_empty(), "{left:?}");
        assert!(dead.iter().all(|p| !root.join(p).exists()));
        assert!(kept.iter().all(|p| root.join(p).exists()));
        assert!(mine.path().exists());
        assert_eq!(disk.plain_rels(root), ["files/a.jpg"]);
        assert!(disk.complete);
    }

    #[test]
    fn a_same_size_same_time_file_with_a_different_phone_sum_is_copied() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let local = root.join("files/a.txt");
        fs::create_dir_all(local.parent().unwrap()).unwrap();
        fs::write(&local, "old").unwrap();
        let (len, mtime) = stamp(&fs::metadata(&local).unwrap());
        let job = Job {
            remote: "/sdcard/a.txt".into(),
            size: len,
            mtime,
            local: local.clone(),
        };
        assert!(
            !Disk::read(root).needs_copy(&job),
            "the quick check skips it"
        );
        let ours = crate::backup::sha256(&local).unwrap();
        let backup = backup_sum(&local);
        assert_eq!(backup.as_deref(), Some(ours.as_str()));
        let other = "f".repeat(64);
        let out = format!("{other}  /sdcard/a.txt\n");
        let same = format!("{}  /sdcard/a.txt\n", ours.to_uppercase());
        let check = |out: &str| {
            contents_differ(
                phone_sums(out).get("/sdcard/a.txt").copied(),
                backup.as_deref(),
            )
        };

        assert!(check(&out), "a different phone sum is copied");
        assert!(!check(&same), "the same sum is not");
        assert!(check(""), "a phone that gave no sum is copied");
        assert!(
            contents_differ(Some(&ours), None),
            "no backup sum is copied"
        );
        assert!(check(&format!("\\{other}  /sdcard/a\\nb.txt\n")));
    }

    #[test]
    fn stop_ends_the_walk_and_leaves_it_incomplete() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.jpg"), "photo").unwrap();
        let cancel = crate::job::Cancel::new();
        cancel.stop();
        let _job = cancel.enter();

        let disk = Disk::read(dir.path());

        assert!(disk.files.is_empty() && !disk.complete);
        let file = dir.path().join("a.jpg");
        assert!(
            disk.stamp(&file).is_some(),
            "an unseen file is still found by asking"
        );
    }

    #[test]
    fn a_backup_not_made_yet_is_read_as_empty_and_complete() {
        let dir = tempfile::tempdir().unwrap();
        let disk = Disk::read(&dir.path().join("new"));
        assert!(disk.files.is_empty() && disk.complete);
    }
}
