//! Temporary folders for plain copies of files on their way to the phone through adb.exe:
//! opened sealed files, and files whose path is too long for it. Restored files and picture
//! message attachments go this way only when the direct way (`Device::send`, which sends them
//! as they are read) is missing or fails; app installers only when the phone does not take them
//! as a stream (`Device::install_streamed`) or an installer's size cannot be learned. A folder
//! for a batch is made only when a file of it needs a plain copy, and is deleted when dropped;
//! folders left by a crash or a killed app are deleted by a later restore once that app is
//! gone, or once they are a day old.
//!
//! They are made in the system's temp folder, except on Linux, where that folder is often kept
//! in memory and only half as big as it (Fedora, Debian 13): a big video or app would not fit.
//! There they go in a folder of the user's own in their cache folder, on the disk.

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

/// A temporary folder for plain copies, made when first needed and deleted with everything
/// in it when dropped.
#[derive(Debug)]
pub(super) struct Scratch {
    dir: Option<PathBuf>,
    next: usize,
    /// In tests, the folder the scratch folder goes in, instead of the usual places.
    base: Option<PathBuf>,
}

impl Scratch {
    /// A scratch folder not yet made: old ones left behind are removed first, in the system's
    /// temp folder and on Linux in the user's cache folder as well. The folder itself is made
    /// by [`Scratch::batch`] when a plain copy first needs one: in the system's temp folder, or
    /// on Linux in the user's cache folder (see the module notes; the temp folder when that
    /// cannot be used).
    pub(super) fn new() -> Self {
        let now = SystemTime::now();
        for home in homes() {
            sweep(&home, now);
        }
        Self {
            dir: None,
            next: 0,
            base: None,
        }
    }

    /// A scratch folder in `base` not yet made, after removing old ones left there first.
    #[cfg(test)]
    pub(super) fn new_in(base: &Path) -> Self {
        sweep(base, SystemTime::now());
        Self {
            dir: None,
            next: 0,
            base: Some(base.to_path_buf()),
        }
    }

    /// A new scratch folder in the test's base folder when there is one, or else in the
    /// system's temp folder, or on Linux in the user's cache folder (see the module notes; the
    /// temp folder when that cannot be used).
    fn make_folder(&self) -> std::io::Result<PathBuf> {
        if let Some(base) = &self.base {
            return Self::new_folder_in(base);
        }
        #[cfg(target_os = "linux")]
        if let Some(cache) = cache_home(|key| std::env::var_os(key))
            && let Ok(made) = Self::new_private(&cache)
        {
            return Ok(made);
        }
        Self::new_folder_in(&std::env::temp_dir())
    }

    /// A new scratch folder in `base`, making `base` for the user alone when it is not there.
    /// Err when `base` is a link, not a folder, or another user's.
    #[cfg(target_os = "linux")]
    fn new_private(base: &Path) -> std::io::Result<PathBuf> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        if let Some(parent) = base.parent() {
            fs::create_dir_all(parent)?;
        }
        match fs::DirBuilder::new().mode(0o700).create(base) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            made => made?,
        }
        let there = fs::symlink_metadata(base)?;
        if !there.is_dir() {
            return Err(std::io::Error::other(
                "the folder for plain copies is not a folder",
            ));
        }
        let made = Self::new_folder_in(base)?;
        let checked = fs::metadata(&made).and_then(|m| {
            // A new folder of a random name, made here: it is this user's.
            if m.uid() != there.uid() {
                return Err(std::io::Error::other(
                    "the folder for plain copies is not this user's",
                ));
            }
            if there.mode() & 0o077 != 0 {
                fs::set_permissions(base, fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        });
        if let Err(e) = checked {
            let _ = fs::remove_dir_all(&made);
            return Err(e);
        }
        Ok(made)
    }

    /// A new scratch folder in `temp`. Its name holds this app's process number, so a later
    /// sweep knows when its owner is gone, and a random part, so no other program can guess it
    /// and make it first.
    fn new_folder_in(temp: &Path) -> std::io::Result<PathBuf> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|e| std::io::Error::other(e.to_string()))?;
        let random: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let name = format!("{PREFIX}{}-{random}", std::process::id());
        let dir = temp.at(&BackupRel::new(&name).ok_or(std::io::ErrorKind::InvalidInput)?);
        make_new_folder(&dir)?;
        Ok(dir)
    }

    /// A new empty sub-folder, for one batch of files that must keep their own names. Makes
    /// the scratch folder first, when there is none yet.
    pub(super) fn batch(&mut self) -> std::io::Result<PathBuf> {
        self.next += 1;
        let root = match self.dir.take() {
            Some(dir) => dir,
            None => self.make_folder()?,
        };
        let dir = root.at(&BackupRel::fixed("batch").numbered('-', self.next));
        self.dir = Some(root);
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
        room_for(local, into)?;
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
            // The copy already has the time of `local`; it is opened again only when that differs.
            if fs::metadata(&copy).and_then(|m| m.modified()).ok() != Some(when) {
                crate::disk::count_open(&copy);
                fs::File::options()
                    .write(true)
                    .open(&copy)?
                    .set_modified(when)?;
            }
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
        room_for(local, into)?;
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
        if let Some(dir) = &self.dir {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// The folders scratch folders are made in, for [`sweep`]: the system's temp folder, and on
/// Linux the user's cache folder as well.
pub fn homes() -> Vec<PathBuf> {
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut homes = vec![std::env::temp_dir()];
    #[cfg(target_os = "linux")]
    homes.extend(cache_home(|key| std::env::var_os(key)));
    homes
}

/// `$XDG_CACHE_HOME/Phone Backup`, or `~/.cache/Phone Backup` when that is not set, as the XDG
/// base directory rules say. A relative setting depends on where the app was started from, so it
/// is not used.
#[cfg(target_os = "linux")]
fn cache_home(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let set = |key| env(key).map(PathBuf::from).filter(|p| p.is_absolute());
    let cache = set("XDG_CACHE_HOME").or_else(|| set("HOME").map(|h| h.join(".cache")))?;
    Some(cache.join("Phone Backup"))
}

/// Err, before anything is copied, when the drive of `into` has no room for a plain copy of
/// `local` and the room it must keep free ([`crate::disk::SPARE`]). Only on Linux, where the
/// copies go to the user's own drive; elsewhere the copy itself fails when the drive fills.
fn room_for(local: &Path, into: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    if !crate::disk::fits(fs::metadata(local)?.len(), crate::disk::free_on(into)) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::StorageFull,
            "this computer's drive has no room for a plain copy",
        ));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (local, into);
    Ok(())
}

/// Makes the folder `dir`, which must not be there yet: one already there may be another
/// program's. On Unix only its owner may open it.
fn make_new_folder(dir: &Path) -> std::io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Removes scratch folders in `temp` whose app is no longer running, and any not changed for a
/// day before `now`. Runs before each restore and at app start, so plain copies a crash left
/// never wait for the next restore.
pub fn sweep(temp: &Path, now: SystemTime) {
    let me = std::process::id();
    for entry in fs::read_dir(temp).into_iter().flatten().flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age > STALE));
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(PREFIX) else {
            continue;
        };
        let owner_gone = rest
            .split('-')
            .next()
            .and_then(|pid| pid.parse::<u32>().ok())
            .is_some_and(|pid| pid != me && !crate::disk::process_alive(pid));
        if (owner_gone || old) && entry.file_type().is_ok_and(|t| t.is_dir()) {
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
        let mut scratch = Scratch::new_in(temp.path());
        fs::write(scratch.batch().unwrap().join("a"), "x").unwrap();
        drop(scratch);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_scratch_makes_its_folder_only_when_a_batch_is_asked_for() {
        let temp = tempfile::tempdir().unwrap();
        let mut scratch = Scratch::new_in(temp.path());
        assert_eq!(names(temp.path()), Vec::<String>::new());

        let first = scratch.batch().unwrap();
        let second = scratch.batch().unwrap();

        assert_eq!(names(temp.path()).len(), 1);
        assert_eq!(first.parent(), second.parent());
        assert_ne!(first, second);
        drop(scratch);
        assert_eq!(names(temp.path()), Vec::<String>::new());
    }

    #[test]
    fn making_a_scratch_sweeps_old_folders_without_a_batch() {
        let temp = tempfile::tempdir().unwrap();
        let gone = format!("phone-backup-push-{}-1", u32::MAX - 2);
        fs::create_dir(temp.path().join(gone)).unwrap();
        let scratch = Scratch::new_in(temp.path());
        assert_eq!(names(temp.path()), Vec::<String>::new());
        drop(scratch);
        assert_eq!(names(temp.path()), Vec::<String>::new());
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
        let name = format!("phone-backup-push-{}-1", std::process::id());
        fs::create_dir(temp.path().join(&name)).unwrap();
        sweep(temp.path(), SystemTime::now());
        assert_eq!(names(temp.path()), [name]);
    }

    #[test]
    fn a_folder_of_a_process_no_longer_running_is_swept_at_once() {
        let temp = tempfile::tempdir().unwrap();
        // No process has this number: Windows numbers them in fours, and Linux's stop far lower.
        let gone = format!("phone-backup-push-{}-1", u32::MAX - 2);
        fs::create_dir(temp.path().join(gone)).unwrap();
        sweep(temp.path(), SystemTime::now());
        assert_eq!(names(temp.path()), Vec::<String>::new());
    }

    #[test]
    fn each_scratch_folder_is_new_and_hard_to_guess() {
        let temp = tempfile::tempdir().unwrap();
        let (mut a, mut b) = (Scratch::new_in(temp.path()), Scratch::new_in(temp.path()));
        a.batch().unwrap();
        b.batch().unwrap();
        let (a_dir, b_dir) = (a.dir.as_ref().unwrap(), b.dir.as_ref().unwrap());
        assert_ne!(a_dir, b_dir);
        let name = a_dir.file_name().unwrap().to_string_lossy().into_owned();
        let random = name.rsplit('-').next().unwrap();
        assert!(
            random.len() >= 32 && random.chars().all(|c| c.is_ascii_hexdigit()),
            "{name}"
        );
        // A folder already there under a name is never taken over.
        assert!(make_new_folder(a_dir).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_scratch_folder_is_the_owners_alone() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let mut s = Scratch::new_in(temp.path());
        s.batch().unwrap();
        let mode = fs::metadata(s.dir.as_ref().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn a_plain_short_file_is_pushed_as_it_is() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.jpg");
        fs::write(&file, "x").unwrap();
        let (at, sum) = Scratch::pushable(&file, "a.jpg", 0, None, true).unwrap();
        assert_eq!((at, sum), (file, None));
    }

    /// Windows only: on Linux a long path needs no copy.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn a_copy_comes_with_the_sum_of_its_bytes_only_when_it_is_needed() {
        let temp = tempfile::tempdir().unwrap();
        let deep = temp.path().join("d".repeat(240));
        fs::create_dir(&deep).unwrap();
        let file = deep.join("a.jpg");
        fs::write(&file, "x").unwrap();
        let mut scratch = Scratch::new_in(temp.path());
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

    /// Windows only: a long path needs a copy there, and its time is set only when it does not
    /// already have the wanted one. On Linux there is no copy.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn a_copy_is_given_its_time_only_when_it_does_not_already_have_it() {
        let temp = tempfile::tempdir().unwrap();
        let deep = temp.path().join("d".repeat(240));
        fs::create_dir(&deep).unwrap();
        let same = deep.join("same.jpg");
        let other = deep.join("other.jpg");
        fs::write(&same, "same").unwrap();
        fs::write(&other, "other").unwrap();
        let when = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(&same)
            .unwrap()
            .set_modified(when)
            .unwrap();
        let mut scratch = Scratch::new_in(temp.path());
        let into = scratch.batch().unwrap();

        let before = crate::disk::opened_under(&into);
        let (copy, _) =
            Scratch::pushable(&same, "same.jpg", 1_700_000_000, Some(&into), false).unwrap();
        assert_eq!(crate::disk::opened_under(&into), before);
        assert_eq!(fs::metadata(&copy).unwrap().modified().unwrap(), when);

        let before = crate::disk::opened_under(&into);
        let (copy, _) =
            Scratch::pushable(&other, "other.jpg", 1_700_000_000, Some(&into), false).unwrap();
        assert_eq!(crate::disk::opened_under(&into), before + 1);
        assert_eq!(fs::metadata(&copy).unwrap().modified().unwrap(), when);
    }

    /// The copies go where the XDG rules put a user's cache; a relative setting is not used.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_keeps_plain_copies_in_the_users_cache_folder() {
        let env = |pairs: &'static [(&str, &str)]| {
            move |key: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| std::ffi::OsString::from(v))
            }
        };
        let both = env(&[("XDG_CACHE_HOME", "/home/ann/cache"), ("HOME", "/home/ann")]);
        let home = env(&[("HOME", "/home/ann")]);
        let relative = env(&[("XDG_CACHE_HOME", "cache"), ("HOME", "/home/ann")]);

        let at = |p: &str| Some(PathBuf::from(p));
        assert_eq!(cache_home(both), at("/home/ann/cache/Phone Backup"));
        assert_eq!(cache_home(home), at("/home/ann/.cache/Phone Backup"));
        assert_eq!(cache_home(relative), at("/home/ann/.cache/Phone Backup"));
        assert_eq!(cache_home(env(&[("HOME", "ann")])), None);
        assert!(homes().contains(&std::env::temp_dir()));
    }

    /// The cache folder is made for the user alone, and one made open to others is closed.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_cache_folder_for_plain_copies_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let mode = |p: &Path| fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777;
        let base = temp.path().join("cache/Phone Backup");

        let made = Scratch::new_private(&base).unwrap();
        assert_eq!((mode(&base), mode(&made)), (0o700, 0o700));
        assert_eq!(made.parent(), Some(base.as_path()));

        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
        let _ = Scratch::new_private(&base).unwrap();
        assert_eq!(mode(&base), 0o700);
    }

    /// A link where the cache folder should be may lead anywhere: it is not used.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_link_in_place_of_the_cache_folder_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let elsewhere = temp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let base = temp.path().join("Phone Backup");
        std::os::unix::fs::symlink(&elsewhere, &base).unwrap();

        assert!(Scratch::new_private(&base).is_err());
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    /// A copy the drive has no room for is refused before a byte is written, so the drive is
    /// never filled.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_plain_copy_the_drive_has_no_room_for_is_not_started() {
        let temp = tempfile::tempdir().unwrap();
        let sealed = temp.path().join("film.mp4.pbenc");
        // A sparse file: as big as the drive is free, and more, but taking no room itself.
        let free = crate::disk::free_on(temp.path()).unwrap();
        fs::File::create(&sealed)
            .unwrap()
            .set_len(free + 1)
            .unwrap();
        let mut scratch = Scratch::new_in(temp.path());
        let into = scratch.batch().unwrap();

        let pushed = Scratch::pushable(&sealed, "film.mp4", 0, Some(&into), false).unwrap_err();
        let opened = Scratch::opened_if_whole(&sealed, "film.mp4", Some(&into), "00").unwrap_err();

        assert_eq!(pushed.kind(), std::io::ErrorKind::StorageFull);
        assert_eq!(opened.kind(), std::io::ErrorKind::StorageFull);
        assert_eq!(fs::read_dir(&into).unwrap().count(), 0);
    }

    /// A path of any length is sent as it is on Linux, whose adb has no 260-letter limit.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_long_path_is_pushed_as_it_is_on_linux() {
        let temp = tempfile::tempdir().unwrap();
        let deep = temp.path().join("d".repeat(240));
        fs::create_dir(&deep).unwrap();
        let file = deep.join("a.jpg");
        fs::write(&file, "x").unwrap();

        assert!(!needs_copy(&file));
        let (at, sum) = Scratch::pushable(&file, "a.jpg", 0, None, true).unwrap();
        assert_eq!((at, sum), (file, None));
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
        let mut scratch = Scratch::new_in(temp.path());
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
