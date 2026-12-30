//! Temporary folders for plain copies of files on their way to the phone through adb.exe:
//! opened sealed files, and files whose path is too long for it. App installers always go this
//! way; restored files only when the direct way (`Device::send`, which sends them as they are
//! read) is missing or fails. Each is deleted when dropped; folders left by a crash or a killed
//! app are deleted by a later restore once that app is gone, or once they are a day old.
//!
//! They are made in the system's temp folder, except on Linux, where that folder is often kept
//! in memory and only half as big as it (Fedora, Debian 13): a big video or app would not fit.
//! There they go in a folder of the user's own in their cache folder, on the disk.

use crate::backup::too_long;
use crate::disk::{BackupRel, BackupRoot};
use crate::store::{copy_opened_until, copy_read_hashed, copy_read_hashed_inside, is_sealed};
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
pub(crate) struct Scratch {
    dir: PathBuf,
    next: usize,
    closed: bool,
}

impl Scratch {
    /// A new, empty folder in the system's temp folder, or on Linux in the user's cache folder
    /// (see the module notes; the temp folder when that cannot be used). Old ones left behind
    /// are removed first.
    pub(crate) fn new() -> std::io::Result<Self> {
        #[cfg(target_os = "linux")]
        if let Some(cache) = cache_home(|key| std::env::var_os(key))
            && let Ok(made) = Self::new_private(&cache)
        {
            return Ok(made);
        }
        Self::new_in(&std::env::temp_dir())
    }

    /// [`Scratch::new_in`] the folder `base`, made for the user alone when it is not there.
    /// Err when `base` is a link, not a folder, or another user's.
    #[cfg(target_os = "linux")]
    fn new_private(base: &Path) -> std::io::Result<Self> {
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
        let made = Self::new_in(base)?;
        // A new folder of a random name, made here: it is this user's.
        if fs::metadata(&made.dir)?.uid() != there.uid() {
            return Err(std::io::Error::other(
                "the folder for plain copies is not this user's",
            ));
        }
        if there.mode() & 0o077 != 0 {
            fs::set_permissions(base, fs::Permissions::from_mode(0o700))?;
        }
        Ok(made)
    }

    /// The folder's name holds this app's process number, so a later sweep knows when its
    /// owner is gone, and a random part, so no other program can guess it and make it first.
    fn new_in(temp: &Path) -> std::io::Result<Self> {
        sweep(temp, SystemTime::now());
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|e| std::io::Error::other(e.to_string()))?;
        let name = format!(
            "{PREFIX}{}-{}",
            std::process::id(),
            crate::password::hex(&random)
        );
        let dir = temp.at(&BackupRel::new(&name).ok_or(std::io::ErrorKind::InvalidInput)?);
        make_new_folder(&dir)?;
        Ok(Self {
            dir,
            next: 0,
            closed: false,
        })
    }

    /// Where the folder is, so a caller can say where anything left in it is.
    pub(crate) fn path(&self) -> &Path {
        &self.dir
    }

    /// The drive holding this folder, in words for the user, for asking them to free space.
    pub(crate) fn drive_words(&self) -> &'static str {
        drive_words_for(&self.dir, |key| std::env::var_os(key))
    }

    /// Deletes the folder now, saying why when it could not be removed. A folder already gone
    /// is fine.
    pub(crate) fn close(mut self) -> std::io::Result<()> {
        self.closed = true;
        match fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// A new empty sub-folder, for one batch of files that must keep their own names.
    pub(crate) fn batch(&mut self) -> std::io::Result<PathBuf> {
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
    /// written. Fails when a copy is needed and there is no folder for it, or once `stop` says
    /// to end the copy.
    pub(super) fn pushable(
        local: &Path,
        name: &str,
        mtime: i64,
        into: Option<&Path>,
        need_sum: bool,
        stop: &dyn Fn() -> bool,
    ) -> std::io::Result<(PathBuf, Option<String>)> {
        if !needs_copy(local) {
            return Ok((local.to_path_buf(), None));
        }
        let into = into.ok_or(std::io::ErrorKind::NotFound)?;
        let copy = into.at(&BackupRel::new(name).ok_or(std::io::ErrorKind::InvalidInput)?);
        room_for(local, into)?;
        // A new file, written whole and opened if sealed: it never takes the original's
        // read-only mark, so it can take its time below.
        let sum = copy_opened_until(local, &copy, need_sum, stop)?;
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
    pub(crate) fn opened_if_whole(
        local: &Path,
        name: &str,
        into: Option<&Path>,
        sum: &str,
    ) -> std::io::Result<Option<PathBuf>> {
        Self::opened_if_whole_until(local, name, into, sum, &|| false)
    }

    /// [`Scratch::opened_if_whole`], ending early once `stop` says to.
    pub(crate) fn opened_if_whole_until(
        local: &Path,
        name: &str,
        into: Option<&Path>,
        sum: &str,
        stop: &dyn Fn() -> bool,
    ) -> std::io::Result<Option<PathBuf>> {
        Self::opened_if_whole_with(local, name, into, sum, |copy| {
            copy_read_hashed(local, copy, stop)
        })
    }

    /// [`Scratch::opened_if_whole_until`], opening `local` through `inside`, never through a
    /// link.
    pub(crate) fn opened_if_whole_until_inside(
        inside: &crate::disk::Inside,
        local: &Path,
        name: &str,
        into: Option<&Path>,
        sum: &str,
        stop: &dyn Fn() -> bool,
    ) -> std::io::Result<Option<PathBuf>> {
        Self::opened_if_whole_with(local, name, into, sum, |copy| {
            copy_read_hashed_inside(local, copy, inside, stop)
        })
    }

    fn opened_if_whole_with(
        local: &Path,
        name: &str,
        into: Option<&Path>,
        sum: &str,
        read: impl FnOnce(&Path) -> std::io::Result<String>,
    ) -> std::io::Result<Option<PathBuf>> {
        let into = into.ok_or(std::io::ErrorKind::NotFound)?;
        let copy = into.at(&BackupRel::new(name).ok_or(std::io::ErrorKind::InvalidInput)?);
        room_for(local, into)?;
        if read(&copy)?.eq_ignore_ascii_case(sum) {
            return Ok(Some(copy));
        }
        fs::remove_file(&copy)?;
        Ok(None)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !self.closed {
            let _ = fs::remove_dir_all(&self.dir);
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
/// base directory rules say, with words for the drive it is on. A relative setting depends on
/// where the app was started from, so it is not used.
#[cfg(target_os = "linux")]
fn cache_source(
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<(&'static str, PathBuf)> {
    let set = |key| env(key).map(PathBuf::from).filter(|p| p.is_absolute());
    if let Some(cache) = set("XDG_CACHE_HOME") {
        return Some((
            "the drive that holds your cache folder",
            cache.join("Phone Backup"),
        ));
    }
    set("HOME").map(|home| {
        (
            "the drive that holds your home folder",
            home.join(".cache").join("Phone Backup"),
        )
    })
}

/// `$XDG_CACHE_HOME/Phone Backup`, or `~/.cache/Phone Backup` when that is not set.
#[cfg(target_os = "linux")]
fn cache_home(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    cache_source(env).map(|(_, cache)| cache)
}

/// The drive holding `dir`, in words for the user: the configured cache folder, its home folder
/// fallback, or the system drive for the temporary folder.
fn drive_words_for(dir: &Path, env: impl Fn(&str) -> Option<std::ffi::OsString>) -> &'static str {
    #[cfg(target_os = "linux")]
    if let Some((words, cache)) = cache_source(env)
        && dir.starts_with(cache)
    {
        return words;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (dir, env);
    "the system drive"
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

/// The process that made the scratch folder `name`, when its name is one this app shipped:
/// `<pid>-<n>` from 2.0 to 2.1, or `<pid>-<32 hex digits>` since. None for any other name.
fn scratch_owner(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(PREFIX)?;
    let (pid, suffix) = rest.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let hex = suffix.len() == 32
        && suffix
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !digits(pid) || suffix.contains('-') || !(digits(suffix) || hex) {
        return None;
    }
    pid.parse().ok()
}

/// Removes scratch folders in `temp` whose app is no longer running, and any not changed for a
/// day before `now`. Only folders with one of this app's scratch names are touched. Runs before
/// each restore and at app start, so plain copies a crash left never wait for the next restore.
pub fn sweep(temp: &Path, now: SystemTime) {
    let me = std::process::id();
    for entry in fs::read_dir(temp).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(pid) = scratch_owner(&name) else {
            continue;
        };
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age > STALE));
        let owner_gone = pid != me && !crate::disk::process_alive(pid);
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
        let name = format!("phone-backup-push-{}-1", std::process::id());
        fs::create_dir(temp.path().join(&name)).unwrap();
        sweep(temp.path(), SystemTime::now());
        assert_eq!(names(temp.path()), [name]);
    }

    #[test]
    fn folders_not_named_like_a_scratch_folder_are_never_swept() {
        let temp = tempfile::tempdir().unwrap();
        let kept = [
            "phone-backup-push-notes",
            "phone-backup-push-1-notes",
            "phone-backup-push-1-2-3",
        ];
        for name in kept {
            fs::create_dir(temp.path().join(name)).unwrap();
        }

        sweep(temp.path(), SystemTime::now() + 2 * STALE);

        let mut expected = kept.to_vec();
        expected.sort_unstable();
        assert_eq!(names(temp.path()), expected);
    }

    #[test]
    fn shipped_scratch_names_are_swept_when_stale_or_their_process_is_gone() {
        let temp = tempfile::tempdir().unwrap();
        let hex = "0123456789abcdef0123456789abcdef";
        let gone = u32::MAX - 2;
        let mine = std::process::id();
        let mut live = [
            format!("phone-backup-push-{mine}-1"),
            format!("phone-backup-push-{mine}-{hex}"),
        ];
        live.sort();
        let dead = [
            format!("phone-backup-push-{gone}-1"),
            format!("phone-backup-push-{gone}-{hex}"),
        ];
        for name in live.iter().chain(&dead) {
            fs::create_dir(temp.path().join(name)).unwrap();
        }

        sweep(temp.path(), SystemTime::now());
        assert_eq!(names(temp.path()), live);

        sweep(temp.path(), SystemTime::now() + 2 * STALE);
        assert_eq!(names(temp.path()), Vec::<String>::new());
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
        let (a, b) = (
            Scratch::new_in(temp.path()).unwrap(),
            Scratch::new_in(temp.path()).unwrap(),
        );
        assert_ne!(a.dir, b.dir);
        let name = a.dir.file_name().unwrap().to_string_lossy().into_owned();
        let random = name.rsplit('-').next().unwrap();
        assert!(
            random.len() >= 32 && random.chars().all(|c| c.is_ascii_hexdigit()),
            "{name}"
        );
        // A folder already there under a name is never taken over.
        assert!(make_new_folder(&a.dir).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_scratch_folder_is_the_owners_alone() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let s = Scratch::new_in(temp.path()).unwrap();
        let mode = fs::metadata(&s.dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn a_plain_short_file_is_pushed_as_it_is() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.jpg");
        fs::write(&file, "x").unwrap();
        let (at, sum) = Scratch::pushable(&file, "a.jpg", 0, None, true, &|| false).unwrap();
        assert_eq!((at, sum), (file, None));
    }

    /// Every read of a file asks whether to stop first, so the asks count the reads.
    #[test]
    fn stop_while_a_sealed_file_is_opened_ends_without_reading_the_rest() {
        use crate::password::{Scope, forget, set_password};
        let root = tempfile::tempdir().unwrap();
        set_password(root.path(), "pw", Scope::All).unwrap();
        let film = root.path().join("files/film.mp4");
        fs::create_dir_all(film.parent().unwrap()).unwrap();
        let bytes = vec![7; 8 << 20];
        let sealed = crate::store::write_file(root.path(), &film, &bytes).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let into = temp.path();
        let asked = std::cell::Cell::new(0);
        let push = |stop_at: usize| {
            asked.set(0);
            Scratch::pushable(&sealed, "film.mp4", 0, Some(into), true, &|| {
                asked.set(asked.get() + 1);
                asked.get() >= stop_at
            })
        };

        let cut = push(3);
        let reads = asked.get();
        let left = fs::read_dir(into).unwrap().count();
        let whole = push(usize::MAX);

        forget(root.path());
        assert!(cut.is_err());
        assert_eq!((reads, left), (3, 0));
        assert!(asked.get() > 5 * reads, "{}", asked.get());
        assert_eq!(fs::read(whole.unwrap().0).unwrap(), bytes);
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
        let mut scratch = Scratch::new_in(temp.path()).unwrap();
        let (first, second) = (scratch.batch().unwrap(), scratch.batch().unwrap());

        let (_, without) =
            Scratch::pushable(&file, "a.jpg", 0, Some(&first), false, &|| false).unwrap();
        let (copy, with) =
            Scratch::pushable(&file, "a.jpg", 0, Some(&second), true, &|| false).unwrap();

        assert_eq!(without, None);
        assert_eq!(with, Some(crate::backup::sha256(&copy).unwrap()));
        assert_eq!(
            with.as_deref(),
            Some("2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881")
        );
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

    #[cfg(target_os = "linux")]
    #[test]
    fn a_scratch_folder_names_the_drive_it_is_really_on() {
        let env = |pairs: &'static [(&str, &str)]| {
            move |key: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| std::ffi::OsString::from(v))
            }
        };
        let dir = |p: &str| PathBuf::from(p);

        let cache = env(&[("XDG_CACHE_HOME", "/home/ann/cache"), ("HOME", "/home/ann")]);
        assert_eq!(
            drive_words_for(
                &dir("/home/ann/cache/Phone Backup/phone-backup-push-1-x"),
                cache
            ),
            "the drive that holds your cache folder"
        );
        let home = env(&[("HOME", "/home/ann")]);
        assert_eq!(
            drive_words_for(
                &dir("/home/ann/.cache/Phone Backup/phone-backup-push-1-x"),
                home
            ),
            "the drive that holds your home folder"
        );
        let relative = env(&[("XDG_CACHE_HOME", "cache"), ("HOME", "/home/ann")]);
        assert_eq!(
            drive_words_for(
                &dir("/home/ann/.cache/Phone Backup/phone-backup-push-1-x"),
                relative
            ),
            "the drive that holds your home folder"
        );
        let neither = env(&[]);
        assert_eq!(
            drive_words_for(&dir("/tmp/phone-backup-push-1-x"), neither),
            "the system drive"
        );
        let with_cache = env(&[("XDG_CACHE_HOME", "/home/ann/cache")]);
        assert_eq!(
            drive_words_for(&dir("/tmp/phone-backup-push-1-x"), with_cache),
            "the system drive"
        );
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
        assert_eq!((mode(&base), mode(&made.dir)), (0o700, 0o700));
        assert_eq!(made.dir.parent(), Some(base.as_path()));

        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
        drop(Scratch::new_private(&base).unwrap());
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
        let mut scratch = Scratch::new_in(temp.path()).unwrap();
        let into = scratch.batch().unwrap();

        let pushed =
            Scratch::pushable(&sealed, "film.mp4", 0, Some(&into), false, &|| false).unwrap_err();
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
        let (at, sum) = Scratch::pushable(&file, "a.jpg", 0, None, true, &|| false).unwrap();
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
        let mut scratch = Scratch::new_in(temp.path()).unwrap();
        let into = scratch.batch().unwrap();

        let got = Scratch::pushable(&file, "a.jpg", 1_700_000_000, Some(&into), true, &|| false);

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
