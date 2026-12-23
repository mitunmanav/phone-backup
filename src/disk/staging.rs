//! Staging files: a new copy is written under a reserved, unique name beside its destination,
//! synced, then renamed over it. Until the rename the old file stays whole, so a Stop, a crash
//! or an unplugged phone can never leave a half-written file under a real name.
//!
//! Every staging name starts with [`PREFIX`] and ends with [`SUFFIX`]; [`is_staging`] tells
//! them apart from a phone's own files, including a phone file that happens to end in `.part`.
//! [`Staged`] is the only writer that makes them: [`write_whole`] and [`write_streamed`] are
//! short ways to use it, so every half-written copy has the same name scheme.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Start of every staging file name.
pub const PREFIX: &str = ".phone-backup-";
/// End of every staging file name.
pub const SUFFIX: &str = ".part";

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// The names of the staging files this run is using.
static IN_USE: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// A name in [`IN_USE`], there until this is dropped.
#[derive(Debug)]
pub(super) struct InUse(String);

impl InUse {
    fn new(name: String) -> InUse {
        let mut names = IN_USE.lock().unwrap_or_else(|e| e.into_inner());
        names.insert(name.clone());
        InUse(name)
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        let mut names = IN_USE.lock().unwrap_or_else(|e| e.into_inner());
        names.remove(&self.0);
    }
}

/// True when this run is using the staging file `name`. Letter case does not count.
fn in_use_here(name: &str) -> bool {
    let names = IN_USE.lock().unwrap_or_else(|e| e.into_inner());
    names.contains(&name.to_ascii_lowercase())
}

/// The staging file or folder `.phone-backup-<what>.part` in `dir`, for work that must not show as a
/// file of the backup until it is done. Only ASCII letters, digits and `-` of `what` are kept,
/// so the name stays one part of a path whatever is passed.
pub fn staging_path(dir: &Path, what: &str) -> PathBuf {
    let what: String = what
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    dir.join(format!("{PREFIX}{what}{SUFFIX}"))
}

/// True for a name this app gives its own unfinished copies. Walks skip these; a phone file
/// named `photo.jpg.part` is not one.
pub fn is_staging(name: &str) -> bool {
    // Without a lower-case copy: paths are checked by the hundred thousand.
    let has = |part: Option<&str>, of: &str| part.is_some_and(|p| p.eq_ignore_ascii_case(of));
    has(name.get(..PREFIX.len()), PREFIX)
        && has(
            name.len()
                .checked_sub(SUFFIX.len())
                .and_then(|at| name.get(at..)),
            SUFFIX,
        )
}

/// The process `pid` that is writing a copy, from the name [`Staged`] gives it,
/// `.phone-backup-<pid>-<n>.part`, or the name versions up to 2.1 gave a whole-file write,
/// `.phone-backup-write-<pid>-<n>.part`, so copies those versions left behind are still
/// cleaned up. Letter case does not count, as for [`is_staging`]. None for any other name.
fn staged_by(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    let middle = lower.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
    let middle = middle.strip_prefix("write-").unwrap_or(middle);
    let (pid, n) = middle.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(pid) && digits(n)).then(|| pid.parse().ok())?
}

/// How long a copy of a process that still seems to run is left alone with nothing written to
/// it. After a crash Windows may give the run's number to another program, which would
/// otherwise keep the copy for as long as it runs, where the times do not show that it is not
/// the writer ([`made_before`]).
const STAGING_KEPT: Duration = Duration::from_secs(24 * 60 * 60);

/// How much older than it is a copy can look beside the start of a process: a FAT or exFAT
/// drive cuts its creation time down to 10 ms, and Windows' clock moves in steps of up to 16 ms.
/// No longer than that, as Windows can give a process's number away again within a second.
const ROUNDED: Duration = Duration::from_millis(30);

/// The end of 1980, in Unix time. A drive that keeps no creation time gives the first day it
/// can name, 1601 or 1980.
const NO_DATE: Duration = Duration::from_secs(347_155_200);

/// True when a file created at `made` was there before a process that started at `started`, which
/// then cannot have made it. False when a time is not known, or when the process seems to start
/// after `now`: the clock was set back since, so its times say nothing.
fn made_before(made: Option<SystemTime>, started: Option<SystemTime>, now: SystemTime) -> bool {
    let (Some(made), Some(started)) = (made, started) else {
        return false;
    };
    made.duration_since(UNIX_EPOCH).is_ok_and(|t| t > NO_DATE)
        && started <= now
        && made.checked_add(ROUNDED).is_some_and(|t| t < started)
}

/// Removes the copies other runs left half written under `root`: files named as [`Staged`]
/// names them (or as older versions did), by another process that is no longer running, so it
/// was killed or crashed, or that nothing wrote to for [`STAGING_KEPT`]. On Windows also those
/// made before the process that has the writer's number now, this one too, was started: the
/// number was given away again. A fresh copy of a process still running is left alone, and so is
/// every one this run is using. Links are never followed, and other staging folders (a pull or
/// an unpack under way) are left alone. Returns the files that could not be removed.
pub fn remove_stale_staging(root: &Path) -> Vec<PathBuf> {
    #[cfg(test)]
    count_walk();
    let mut left = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // DirEntry::file_type does not follow links.
            match entry.file_type() {
                Ok(t) if t.is_dir() && !is_staging(&name) => todo.push(entry.path()),
                Ok(t) if t.is_file() => left.extend(remove_if_stale(&entry, &name)),
                _ => {}
            }
        }
    }
    left
}

/// For a file a walk found, `entry` named `name`: removes it when it is a copy another run left
/// half written, as [`remove_stale_staging`] tells them. Returns its path when it is one and
/// could not be removed. A walk that reads the folders anyway calls this instead of walking
/// them all again.
pub fn remove_if_stale(entry: &fs::DirEntry, name: &str) -> Option<PathBuf> {
    let untouched = || {
        entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age >= STAGING_KEPT))
    };
    // By its creation time: a copy still being written can have the phone's own old date as its
    // modified time already.
    let older_than = |pid| {
        let made = entry.metadata().and_then(|m| m.created()).ok();
        made_before(made, super::process_started(pid), SystemTime::now())
    };
    let stale = staged_by(name).is_some_and(|pid| match pid == std::process::id() {
        // The times alone are not enough here: a photo moved aside keeps its own old one.
        true => !in_use_here(name) && older_than(pid),
        false => !super::process_alive(pid) || untouched() || older_than(pid),
    });
    (stale && fs::remove_file(entry.path()).is_err()).then(|| entry.path())
}

#[cfg(test)]
thread_local! {
    /// Walks of a whole backup folder made on this thread, for tests that count them.
    static WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts a walk of a whole backup folder. Tests only.
#[cfg(test)]
pub(crate) fn count_walk() {
    WALKS.set(WALKS.get() + 1);
}

/// Walks of a whole backup folder made on this thread so far. Tests only.
#[cfg(test)]
pub(crate) fn walks() -> usize {
    WALKS.get()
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
/// every walk and replaces nothing but the empty file. It counts as in use until this run ends.
pub fn reserve(dest: &Path) -> io::Result<PathBuf> {
    let (path, _, in_use) = reserve_beside(dest)?;
    std::mem::forget(in_use);
    Ok(path)
}

/// [`reserve`], with the new file open, and in use until the last part is dropped.
pub(super) fn reserve_beside(dest: &Path) -> io::Result<(PathBuf, File, InUse)> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    for _ in 0..128 {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("{PREFIX}{}-{id}{SUFFIX}", std::process::id());
        let part = parent.join(&name);
        // In use before it is there, so no walk ever finds it unknown.
        let in_use = InUse::new(name);
        match File::create_new(&part) {
            Ok(file) => return Ok((part, file, in_use)),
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
    /// All that was written is on the drive already ([`flush_staged`]).
    flushed: bool,
    _in_use: InUse,
}

impl Staged {
    /// Reserves a new, empty staging file in `dest`'s folder. The name is unique for this
    /// process and is never one that already exists, so another writer's file is never reused.
    pub fn new(dest: &Path) -> io::Result<Self> {
        reach(Step::Reserve)?;
        let (part, file, in_use) = reserve_beside(dest)?;
        Ok(Self {
            part,
            dest: dest.to_path_buf(),
            file: Some(file),
            flushed: false,
            _in_use: in_use,
        })
    }

    /// Where to write the new copy, for tools such as `adb pull` that write by path.
    pub fn path(&self) -> &Path {
        &self.part
    }

    /// The open staging file, for writing in this process.
    pub fn file(&mut self) -> io::Result<&mut File> {
        self.flushed = false;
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

    /// [`Staged::commit`] for a destination that must not be there: when a file has the name,
    /// even one that took it a moment ago, it is left as it is and this fails with
    /// `AlreadyExists`. On any error the staging file is removed.
    pub fn commit_new(mut self) -> io::Result<()> {
        let result = self
            .sync()
            .and_then(|()| reach(Step::Rename))
            .and_then(|()| {
                patiently(std::time::Duration::from_millis(100), || {
                    rename_new(&self.part, &self.dest)
                })
            });
        if result.is_err() {
            self.file = None;
            let _ = fs::remove_file(&self.part);
        }
        self.part = PathBuf::new();
        result
    }

    /// Syncs the staging file, opening it first when an outside tool wrote it by path. Not once
    /// more when [`flush_staged`] did it and nothing was written since.
    fn sync(&mut self) -> io::Result<()> {
        if self.flushed {
            return Ok(());
        }
        reach(Step::Sync)?;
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

/// Writes `bytes` to `path` whole: through a [`Staged`] copy that is synced, then renamed over
/// it. When anything fails, the old file (or no file) stays and the copy is removed. A crash
/// may leave the copy behind under its staging name, which walks skip and
/// [`remove_stale_staging`] removes later.
pub fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_streamed(path, |file| {
        // In two halves, so a test can cut the write off in the middle.
        let (first, rest) = bytes.split_at(bytes.len() / 2);
        file.write_all(first)?;
        reach(Step::Write)?;
        file.write_all(rest)
    })
}

/// [`write_whole`] for a file only this user may read, such as a page holding a recovery key. On
/// Linux the new copy is made readable by its owner alone (0600) before a byte is written in it,
/// so another account on the computer never reads it, even for a moment; elsewhere the file
/// gets the folder's usual rights.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    return write_streamed(path, |file| {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(bytes)
    });
    #[cfg(not(target_os = "linux"))]
    write_whole(path, bytes)
}

/// Like [`write_whole`] for a payload written in parts: `write` gets the staging file.
pub fn write_streamed(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let mut staged = Staged::new(path)?;
    write(staged.file()?)?;
    staged.commit()
}

/// A new, empty file at `path`, for bytes this app receives from a phone: only in a staging
/// folder, where the file waits, under no real name, until [`flush_all`] has flushed it and it
/// is renamed into its place. `path` must not exist yet. A crash leaves it in that folder, which
/// is cleared as a whole.
pub fn create_copy(path: &Path) -> io::Result<File> {
    reach(Step::Reserve)?;
    count_open(path);
    File::create_new(path)
}

/// Files this app opened to write or flush them, for tests that count them: on any thread, as
/// flushes run on several.
#[cfg(test)]
static OPENED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Counts an open of `path` for [`opened_under`].
pub(crate) fn count_open(path: &Path) {
    #[cfg(test)]
    OPENED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(path.to_path_buf());
    let _ = path;
}

/// How many times files in `dir` were opened to be written or flushed. Tests only.
#[cfg(test)]
pub(crate) fn opened_under(dir: &Path) -> usize {
    OPENED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|p| p.starts_with(dir))
        .count()
}

/// Flushes each file of `paths` to the drive, up to `threads` at once, and says for each, in the
/// same order, whether that worked. Each is opened for writing, which Windows needs to flush a
/// file another program wrote, such as one `adb pull` made. Only a file whose flush worked may
/// then take its real name, as [`Staged::commit`] renames only after its own flush.
pub fn flush_all(paths: &[&Path], threads: usize) -> Vec<io::Result<()>> {
    flush_all_open(paths.iter().map(|&p| (p, None)).collect(), threads)
}

/// [`flush_all`], for files some of which are still open from being written here: those are
/// flushed through the handle they were written with, not opened again.
pub fn flush_all_open(files: Vec<(&Path, Option<File>)>, threads: usize) -> Vec<io::Result<()>> {
    // A test's cut is counted here, a step for each file in order, on the calling thread: the
    // threads below cannot see it.
    let mut done: Vec<io::Result<()>> = files.iter().map(|_| reach(Step::Sync)).collect();
    let todo: Vec<usize> = (0..files.len())
        .filter(|&i| done.get(i).is_some_and(Result::is_ok))
        .collect();
    // Each still open file is taken by the thread that flushes it, and closed there.
    let files: Vec<(&Path, std::sync::Mutex<Option<File>>)> = files
        .into_iter()
        .map(|(path, file)| (path, std::sync::Mutex::new(file)))
        .collect();
    let next = AtomicUsize::new(0);
    let work = || {
        let mut mine = Vec::new();
        while let Some(&i) = todo.get(next.fetch_add(1, Ordering::Relaxed)) {
            if let Some((path, open)) = files.get(i) {
                let open = open.lock().unwrap_or_else(|e| e.into_inner()).take();
                mine.push((
                    i,
                    match open {
                        Some(file) => file.sync_all(),
                        None => flush(path),
                    },
                ));
            }
        }
        mine
    };
    let flushed = std::thread::scope(|s| {
        let others: Vec<_> = (1..threads.min(todo.len()))
            .map(|_| s.spawn(work))
            .collect();
        let mut all = work();
        for other in others {
            // A panic in a flush is passed on, as it would be without threads.
            all.extend(
                other
                    .join()
                    .unwrap_or_else(|e| std::panic::resume_unwind(e)),
            );
        }
        all
    });
    for (i, result) in flushed {
        if let Some(slot) = done.get_mut(i) {
            *slot = result;
        }
    }
    done
}

/// [`flush_all`] for `copies` that wait to take their places together: each that was flushed is
/// closed, and its [`Staged::commit`] then only renames it. One that was not must be dropped.
pub fn flush_staged(copies: &mut [&mut Staged], threads: usize) -> Vec<io::Result<()>> {
    let open: Vec<Option<File>> = copies.iter_mut().map(|c| c.file.take()).collect();
    let files = copies.iter().map(|c| c.part.as_path()).zip(open).collect();
    let done = flush_all_open(files, threads);
    for (copy, flushed) in copies.iter_mut().zip(&done) {
        copy.flushed = flushed.is_ok();
    }
    done
}

/// Flushes the file at `path` to the drive. Writing access is needed to flush on Windows.
fn flush(path: &Path) -> io::Result<()> {
    count_open(path);
    fs::OpenOptions::new().write(true).open(path)?.sync_all()
}

/// Makes the drive that holds `path` write out every change it still keeps in memory. Linux
/// keeps writes to a USB drive in memory for up to about half a minute, where Windows writes
/// them out at once: a drive pulled out right after a job could lose the job's newest files, and
/// a FAT drive could be damaged. The nearest folder of `path` that is there is used, so a folder
/// just moved away still finds its drive. A drive that could not write something out says so.
#[cfg(target_os = "linux")]
pub fn flush_drive(path: &Path) -> io::Result<()> {
    #[cfg(test)]
    {
        FLUSHES.set(FLUSHES.get() + 1);
        if FAIL_AT.get() == Some(Step::Sync) {
            return Err(io::Error::other("a test made the drive fail to write out"));
        }
    }
    let at = path
        .ancestors()
        .find_map(|p| File::open(p).ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no folder of it is there"))?;
    rustix::fs::syncfs(&at).map_err(io::Error::from)
}

/// How many times this thread has had a drive write out. Tests only.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn drive_flushes() -> usize {
    FLUSHES.get()
}

/// Writes the files of a folder that is itself unfinished, under a staging name, and takes its
/// real name in one rename once every file in it is whole and flushed, as an archive being
/// unpacked does. Each is written under its own name: no staging copy and no rename. A crash
/// there leaves no file under a real name, only that folder, which is removed whole. The files
/// are flushed to the drive in batches, several at once where the drive gains from it, through
/// the handles they were written with. The folder may take its name only after
/// [`Unfinished::flush`] went well for the last of them.
pub struct Unfinished {
    /// Written, not flushed yet, and still open.
    waiting: Vec<(PathBuf, File)>,
    /// How much those hold.
    bytes: u64,
    threads: usize,
}

/// The most files that wait for their flush together, and the most bytes, so little is lost to a
/// drive that is pulled out and a full drive says so soon. One big file may hold more.
const WAITING_FILES: usize = 200;
const WAITING_BYTES: u64 = 64 << 20;

impl Unfinished {
    /// For files to be written in the unfinished folder `dir`.
    pub fn new(dir: &Path) -> Unfinished {
        Unfinished {
            waiting: Vec::new(),
            bytes: 0,
            threads: super::flush_threads(dir),
        }
    }

    /// Writes a new file at `path` with `write`; it is flushed later. `path` must not exist
    /// yet. On error the file is removed.
    pub fn write<T>(
        &mut self,
        path: &Path,
        write: impl FnOnce(&mut File) -> io::Result<T>,
    ) -> io::Result<T> {
        reach(Step::Reserve)?;
        let mut file = File::create_new(path)?;
        match write(&mut file).and_then(|out| Ok((out, file.metadata()?.len()))) {
            Ok((out, len)) => {
                self.bytes = self.bytes.saturating_add(len);
                self.waiting.push((path.to_path_buf(), file));
                Ok(out)
            }
            Err(e) => {
                drop(file);
                let _ = fs::remove_file(path);
                Err(e)
            }
        }
    }

    /// [`Unfinished::flush`], once enough files wait for it.
    pub fn flush_when_full(&mut self) -> Result<(), (PathBuf, io::Error)> {
        match self.waiting.len() >= WAITING_FILES || self.bytes >= WAITING_BYTES {
            true => self.flush(),
            false => Ok(()),
        }
    }

    /// Flushes every file written since the last flush. Err names the first that could not be:
    /// the folder must then not take its name.
    pub fn flush(&mut self) -> Result<(), (PathBuf, io::Error)> {
        self.bytes = 0;
        let (paths, open): (Vec<PathBuf>, Vec<File>) = self.waiting.drain(..).unzip();
        let files = paths.iter().map(PathBuf::as_path);
        let done = flush_all_open(
            files.zip(open.into_iter().map(Some)).collect(),
            self.threads,
        );
        for (path, flushed) in paths.into_iter().zip(done) {
            flushed.map_err(|e| (path, e))?;
        }
        Ok(())
    }
}

/// Copies the file at `from` to `to` whole, as [`write_whole`] writes: `to` is either as it
/// was or the full copy, never half of it.
pub fn copy_whole(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = File::open(from)?;
    write_streamed(to, |file| io::copy(&mut source, file).map(drop))
}

/// Adds `text` to the end of `file` and syncs it to the disk. A crash may leave only the start of
/// `text`, so a reader of such a file passes over a last line cut short.
pub fn append_synced(file: &mut File, text: &str) -> io::Result<()> {
    reach(Step::Reserve)?;
    // In two halves, so a test can cut the write off in the middle.
    let (first, rest) = text.as_bytes().split_at(text.len() / 2);
    file.write_all(first)?;
    reach(Step::Write)?;
    file.write_all(rest)?;
    reach(Step::Sync)?;
    file.sync_data()
}

/// Deletes the file at `path`.
pub fn delete(path: &Path) -> io::Result<()> {
    reach(Step::Delete)?;
    fs::remove_file(path)
}

/// The steps that change the disk: those of a write through [`Staged`], in order, and deleting a
/// file. Tests make one of them fail to show that a job cut off anywhere leaves each file as it
/// was or whole and new.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Making the staging file.
    Reserve,
    /// Writing the new contents ([`write_whole`] fails half way through).
    Write,
    /// Flushing the staging file to the disk.
    Sync,
    /// Renaming the staging file over the destination, or moving any other file.
    Rename,
    /// Deleting a file with [`delete`].
    Delete,
}

#[cfg(test)]
thread_local! {
    /// The step a test wants the next write on this thread to fail at.
    static FAIL_AT: std::cell::Cell<Option<Step>> = const { std::cell::Cell::new(None) };
    /// The cut [`cut_off`] has asked for.
    static CUT: std::cell::Cell<Option<Cut>> = const { std::cell::Cell::new(None) };
    /// What [`at_each_step`] calls.
    static LOOK: std::cell::RefCell<Option<std::rc::Rc<dyn Fn()>>> =
        const { std::cell::RefCell::new(None) };
    /// How many times [`flush_drive`] ran on this thread.
    #[cfg(target_os = "linux")]
    static FLUSHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What the steps after the one [`cut_off`] fails do.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum After {
    /// They work: the drive was full, or a file was held, for a moment.
    Works,
    /// They fail too: the drive was unplugged.
    Fails,
    /// There are none, and nothing tidies up: the app was killed. This ends the process, so
    /// only a [`Killable`] job asks for it.
    Killed,
}

#[cfg(test)]
#[derive(Clone, Copy)]
struct Cut {
    /// Steps still to pass before the one that fails.
    left: usize,
    after: After,
    /// The step that fails was reached.
    made: bool,
}

/// Runs `job` with its step number `n` (from 0) failing, whatever kind of step it is. Returns what
/// `job` did, and false when it has no such step, so ran whole. Tests only.
#[cfg(test)]
pub(crate) fn cut_off<T>(n: usize, after: After, job: impl FnOnce() -> T) -> (T, bool) {
    CUT.set(Some(Cut {
        left: n,
        after,
        made: false,
    }));
    let done = job();
    (done, CUT.take().is_some_and(|c| c.made))
}

/// How a process that [`cut_off`] killed ends, unlike one that did its whole job or panicked.
#[cfg(test)]
const KILLED: i32 = 86;

/// A job a test runs in a process of its own, to kill it at any step as Task Manager or a crash
/// would: no error is returned, no clean-up runs, and the process is gone when the test goes on.
#[cfg(test)]
pub(crate) struct Killable {
    test: &'static str,
}

#[cfg(test)]
impl Killable {
    const STEP: &str = "PHONE_BACKUP_KILL_AT";
    const DIR: &str = "PHONE_BACKUP_KILL_IN";

    /// The first thing a test does. `test` is that test's full name: the new process runs the
    /// same test, and there this does `job` on the folder given to [`Killable::run`] and ends.
    pub(crate) fn new(test: &'static str, job: impl FnOnce(&Path)) -> Killable {
        if let (Ok(n), Some(dir)) = (std::env::var(Self::STEP), std::env::var_os(Self::DIR)) {
            let n = n.parse().unwrap();
            cut_off(n, After::Killed, || job(Path::new(&dir)));
            std::process::exit(0);
        }
        Killable { test }
    }

    /// Does the job on `dir`, killed just before its step number `n` (from 0). False when it has
    /// no such step, so ran whole.
    pub(crate) fn run(&self, n: usize, dir: &Path) -> bool {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([self.test, "--exact", "--nocapture", "--test-threads=1"])
            .env(Self::STEP, n.to_string())
            .env(Self::DIR, dir)
            // Its temporary files go with `dir`, as it never deletes them itself.
            .envs([("TMP", dir), ("TMPDIR", dir)])
            .output()
            .unwrap();
        match out.status.code() {
            Some(KILLED) => true,
            Some(0) => false,
            _ => panic!("step {n}: {}", String::from_utf8_lossy(&out.stderr)),
        }
    }
}

/// Counts a step for [`cut_off`]; true when it must fail. A fake phone counts its own steps with
/// it, so a job that changes both the phone and this computer is cut off between any two.
#[cfg(test)]
pub(crate) fn cut_here() -> bool {
    let Some(mut cut) = CUT.get() else {
        return false;
    };
    let fails = match (cut.made, cut.left) {
        (true, _) => cut.after == After::Fails,
        (false, 0) => true,
        (false, _) => false,
    };
    if fails && cut.after == After::Killed {
        std::process::exit(KILLED);
    }
    cut.made |= fails;
    cut.left = cut.left.saturating_sub(1);
    CUT.set(Some(cut));
    fails
}

/// Makes the next writes on this thread fail at `step` until it is called with None. Tests only.
#[cfg(test)]
pub(crate) fn fail_at(step: Option<Step>) {
    FAIL_AT.with(|f| f.set(step));
}

/// Runs `job` with `look` called just before each of its steps on this thread, to look at the
/// drive as a power cut there would leave it. Tests only.
#[cfg(test)]
pub(crate) fn at_each_step<T>(look: impl Fn() + 'static, job: impl FnOnce() -> T) -> T {
    LOOK.set(Some(std::rc::Rc::new(look)));
    let done = job();
    LOOK.set(None);
    done
}

/// Every file under `dir`, unfinished copies and staging folders too. Tests only.
#[cfg(test)]
pub(crate) fn every_file(dir: &Path) -> Vec<PathBuf> {
    let (mut files, mut todo) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(t) if t.is_dir() => todo.push(entry.path()),
                _ => files.push(entry.path()),
            }
        }
    }
    files
}

/// The files under `dir`, unfinished ones too, that hold `text`: a protected file's own bytes,
/// open to anyone. Tests only.
#[cfg(test)]
pub(crate) fn files_holding(dir: &Path, text: &str) -> Vec<PathBuf> {
    let mut files = every_file(dir);
    files.retain(|f| {
        let bytes = fs::read(f).unwrap_or_default();
        // The library's own search is quick in a test build too.
        String::from_utf8_lossy(&bytes).contains(text)
    });
    files
}

/// Ok, except in a test that asked for a failure at `step`.
fn reach(step: Step) -> io::Result<()> {
    #[cfg(test)]
    if let Some(look) = LOOK.with_borrow(Clone::clone) {
        look();
    }
    #[cfg(test)]
    if FAIL_AT.with(std::cell::Cell::get) == Some(step) || cut_here() {
        return Err(io::Error::other(format!(
            "a test cut the write off at {step:?}"
        )));
    }
    let _ = step;
    Ok(())
}

/// Renames `from` over `to`, trying again for about a second while another program holds
/// either file open, as antivirus does for a moment when it scans a new or replaced file.
pub fn rename_patiently(from: &Path, to: &Path) -> io::Result<()> {
    reach(Step::Rename)?;
    patiently(std::time::Duration::from_millis(100), || {
        fs::rename(from, to)
    })
}

/// Renames `from` to `to` only when nothing is at `to`: `AlreadyExists` otherwise, and `to` is
/// left as it is.
#[cfg(windows)]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both names are NUL-terminated and outlive the call. Without
    // MOVEFILE_REPLACE_EXISTING, Windows refuses a name that is taken.
    let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Renames `from` to `to` only when nothing is at `to`: `AlreadyExists` otherwise, and `to` is
/// left as it is. A second name is made, which fails on a taken name, and the first removed. A
/// drive without second names (FAT) falls back to a rename once `to` is found free.
#[cfg(not(windows))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    match fs::hard_link(from, to) {
        // The copy is in place under `to`; a staging name left over is swept later.
        Ok(()) => {
            let _ = fs::remove_file(from);
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
        Err(_) if fs::symlink_metadata(to).is_ok() => {
            Err(io::Error::from(io::ErrorKind::AlreadyExists))
        }
        Err(_) => fs::rename(from, to),
    }
}

/// Renames the folder `from` to `to` only when nothing is at `to`, not even an empty folder. A
/// program that has a file in it open for a moment, as antivirus does, is waited for a short
/// while only: the caller can move the files one by one instead.
pub(crate) fn rename_new_folder(from: &Path, to: &Path) -> io::Result<()> {
    reach(Step::Rename)?;
    #[cfg(windows)]
    return patiently(std::time::Duration::from_millis(20), || {
        rename_new(from, to)
    });
    // A rename there takes the place of an empty folder, and there is no second name for one.
    #[cfg(not(windows))]
    {
        let _ = (from, to);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// Runs `step` again, `wait` apart and up to ten more times, while another program holds a
/// file it needs.
pub(super) fn patiently<T>(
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

    #[cfg(target_os = "linux")]
    #[test]
    fn a_private_file_can_be_read_by_its_owner_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let page = dir.path().join("key.html");
        // A copy saved before, readable by everyone, is replaced by an owner-only one.
        fs::write(&page, "old").unwrap();
        fs::set_permissions(&page, fs::Permissions::from_mode(0o644)).unwrap();

        write_private(&page, b"ABCD-EFGH").unwrap();

        assert_eq!(fs::read(&page).unwrap(), b"ABCD-EFGH");
        assert_eq!(
            fs::metadata(&page).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn a_staging_path_is_one_staging_name() {
        let dir = Path::new("d");
        assert_eq!(
            staging_path(dir, "pulling-12"),
            dir.join(".phone-backup-pulling-12.part")
        );
        for what in ["../x", "a/b", "c:\\d", "e f.", ""] {
            let path = staging_path(dir, what);
            assert_eq!(path.parent(), Some(dir), "{what}");
            let name = path.file_name().unwrap().to_str().unwrap();
            assert!(is_staging(name), "{what}: {name}");
            assert!(
                name.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-.".contains(c))
            );
        }
    }
    use std::io::Write;

    /// On Windows, a sharing violation (error 32) is what a scanner holding the file gives.
    /// Linux has no such error.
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
        // Letters of more than one byte where the name is cut are no trouble.
        assert!(!is_staging(".phone-backupé-.parté"));
        assert!(!is_staging("é"));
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
    fn a_half_copy_named_in_capitals_is_removed_like_any_other() {
        let dir = tempfile::tempdir().unwrap();
        let upper = dir.path().join(".PHONE-BACKUP-999999-2.PART");
        let mixed = dir.path().join(".Phone-Backup-Write-999999-3.Part");
        fs::write(&upper, "x").unwrap();
        fs::write(&mixed, "x").unwrap();

        let left = remove_stale_staging(dir.path());

        assert!(left.is_empty(), "{left:?}");
        assert!(!upper.exists());
        assert!(!mixed.exists());
    }

    #[test]
    fn a_staging_name_in_any_case_says_who_wrote_it() {
        for name in [
            ".phone-backup-12-0.part",
            ".PHONE-BACKUP-12-0.PART",
            ".Phone-Backup-Write-12-0.Part",
        ] {
            assert!(is_staging(name), "{name}");
            assert_eq!(staged_by(name), Some(12), "{name}");
        }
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
    fn a_day_old_copy_goes_even_when_its_process_number_is_in_use_again() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        // A running process that took the number of the one that crashed.
        let mut other = std::process::Command::new(if cfg!(windows) { "cmd" } else { "cat" })
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let old = at(&format!(".phone-backup-{}-0.part", other.id()));
        let fresh = at(&format!(".phone-backup-{}-1.part", other.id()));
        fs::write(&old, "x").unwrap();
        fs::write(&fresh, "x").unwrap();
        let two_days_ago =
            std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 86_400);
        File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(two_days_ago)
            .unwrap();

        let left = remove_stale_staging(dir.path());
        let _ = other.kill();
        let _ = other.wait();

        assert!(left.is_empty(), "{left:?}");
        assert!(!old.exists());
        assert!(fresh.exists());
    }

    /// Another process that runs until it is dropped.
    #[cfg(windows)]
    struct Other(std::process::Child);

    #[cfg(windows)]
    impl Other {
        fn start() -> Other {
            let started = std::process::Command::new("cmd")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .spawn();
            Other(started.unwrap())
        }
    }

    #[cfg(windows)]
    impl Drop for Other {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Gives the file at `path` the creation time `made` and the modified time `changed`.
    #[cfg(windows)]
    fn set_dates(path: &Path, made: SystemTime, changed: SystemTime) {
        use std::os::windows::fs::FileTimesExt;
        let dates = fs::FileTimes::new().set_created(made).set_modified(changed);
        let file = File::options().write(true).open(path).unwrap();
        file.set_times(dates).unwrap();
    }

    /// Windows gave the number of a run that crashed to another program.
    #[cfg(windows)]
    #[test]
    fn a_copy_made_before_the_process_with_its_number_started_goes() {
        let dir = tempfile::tempdir().unwrap();
        let other = Other::start();
        let now = SystemTime::now();
        for name in ["", "write-"] {
            let left = format!(".phone-backup-{name}{}-0.part", other.0.id());
            let left = dir.path().join(left);
            fs::write(&left, "an open copy").unwrap();
            set_dates(&left, now - Duration::from_secs(3600), now);
        }

        let left = remove_stale_staging(dir.path());

        assert!(left.is_empty(), "{left:?}");
        assert_eq!(every_file(dir.path()), Vec::<PathBuf>::new());
    }

    /// A copy gets the phone's own old date before it is renamed: that says nothing about when
    /// it was made.
    #[cfg(windows)]
    #[test]
    fn a_copy_made_after_its_process_started_stays_whatever_its_modified_time() {
        let dir = tempfile::tempdir().unwrap();
        let other = Other::start();
        let theirs = format!(".phone-backup-{}-0.part", other.0.id());
        let theirs = dir.path().join(theirs);
        fs::write(&theirs, "x").unwrap();
        // Before that process started, and not yet the day after which any copy goes.
        let now = SystemTime::now();
        set_dates(&theirs, now, now - Duration::from_secs(2 * 3600));
        // Of this process, with a number it never gave out, so only the times speak for it.
        let mine = format!(".phone-backup-{}-4000000000.part", std::process::id());
        let mine = dir.path().join(mine);
        fs::write(&mine, "x").unwrap();
        set_dates(&mine, now, UNIX_EPOCH + Duration::from_secs(1_000_000_000));

        let left = remove_stale_staging(dir.path());

        assert!(left.is_empty(), "{left:?}");
        assert!(theirs.exists());
        assert!(mine.exists());
    }

    /// Windows gave the number of a run that crashed to this very run.
    #[cfg(windows)]
    #[test]
    fn a_copy_an_earlier_process_with_this_ones_number_left_goes() {
        let dir = tempfile::tempdir().unwrap();
        let left = format!(".phone-backup-{}-4000000000.part", std::process::id());
        let left = dir.path().join(left);
        fs::write(&left, "an open copy").unwrap();
        let now = SystemTime::now();
        set_dates(&left, now - Duration::from_secs(2 * 86_400), now);

        assert!(remove_stale_staging(dir.path()).is_empty());

        assert!(!left.exists());
    }

    /// A copy this run is using stays though its creation time is from before the run: a photo
    /// moved aside keeps its own, Windows gives a file made again under the same name the old
    /// one, and the clock can be set back.
    #[cfg(windows)]
    #[test]
    fn a_copy_this_run_is_using_stays_even_when_it_looks_older_than_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.jpg");
        let long_ago = SystemTime::now() - Duration::from_secs(30 * 86_400);
        fs::write(&photo, "the only copy").unwrap();
        set_dates(&photo, long_ago, long_ago);
        let aside = reserve(&photo).unwrap();
        rename_patiently(&photo, &aside).unwrap();
        let staged = Staged::new(&photo).unwrap();
        let part = staged.path().to_path_buf();
        set_dates(&part, long_ago, long_ago);

        assert!(remove_stale_staging(dir.path()).is_empty());

        assert_eq!(fs::read(&aside).unwrap(), b"the only copy");
        assert!(part.exists());
        drop(staged);

        // Done with: the same name now is one an earlier run left.
        fs::write(&part, "x").unwrap();
        set_dates(&part, long_ago, long_ago);
        assert!(remove_stale_staging(dir.path()).is_empty());
        assert!(!part.exists());
        assert!(aside.exists());
    }

    #[test]
    fn only_times_that_can_be_trusted_tell_that_a_copy_is_older_than_a_process() {
        let at = |ms: u64| Some(UNIX_EPOCH + Duration::from_millis(1_790_000_000_000 + ms));
        let now = at(100_000).unwrap();
        let started = at(50_000);

        assert!(made_before(at(0), started, now));
        // Its number was in use again within a tenth of a second.
        assert!(made_before(at(49_900), started, now));
        // Made as the process started or later. A drive and Windows' clock round down, so a
        // copy can look a little older than it is.
        assert!(!made_before(at(49_975), started, now));
        assert!(!made_before(started, started, now));
        assert!(!made_before(at(60_000), started, now));
        // One of the times cannot be read, or the drive keeps no creation time.
        assert!(!made_before(None, started, now));
        assert!(!made_before(at(0), None, now));
        assert!(!made_before(Some(UNIX_EPOCH), started, now));
        let first_day_of_fat = UNIX_EPOCH + Duration::from_secs(315_532_800);
        assert!(!made_before(Some(first_day_of_fat), started, now));
        // The clock was set back to before the process started.
        assert!(!made_before(at(0), started, at(40_000).unwrap()));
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

    /// As when antivirus scans the old file the moment the new one is to replace it. Windows
    /// only: Linux lets a file be replaced while another program has it open.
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

    /// Every step of a write is cut off in turn, and a crash right after each one is played
    /// out too: the destination always holds the old file or the whole new one.
    #[test]
    fn a_write_cut_off_at_any_step_leaves_the_old_file_or_the_whole_new_one() {
        let new = b"the whole new mark, long enough to be cut in half".as_slice();
        for step in [Step::Reserve, Step::Write, Step::Sync, Step::Rename] {
            let dir = tempfile::tempdir().unwrap();
            let dest = dir.path().join("mark");
            fs::write(&dest, "old").unwrap();

            fail_at(Some(step));
            let failed = write_whole(&dest, new);
            fail_at(None);

            assert!(failed.is_err(), "{step:?}");
            assert_eq!(fs::read(&dest).unwrap(), b"old", "{step:?}");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "{step:?}");

            write_whole(&dest, new).unwrap();
            assert_eq!(fs::read(&dest).unwrap(), new, "{step:?}");
        }
    }

    #[test]
    fn a_crash_before_the_rename_leaves_the_old_file_and_a_copy_cleanup_knows() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("mark");
        fs::write(&dest, "old").unwrap();
        let mut staged = Staged::new(&dest).unwrap();
        staged.file().unwrap().write_all(b"half").unwrap();
        let part = staged.path().to_path_buf();
        // The app ends here: nothing removes the copy or renames it.
        std::mem::forget(staged);

        assert_eq!(fs::read(&dest).unwrap(), b"old");
        let name = part.file_name().unwrap().to_string_lossy().into_owned();
        assert!(is_staging(&name), "{name}");
        assert_eq!(staged_by(&name), Some(std::process::id()));
    }

    /// What the crash tests of other modules stand on: a killed process tidies nothing, and what
    /// it left is known for a dead process's copy.
    #[test]
    fn a_write_killed_at_any_step_leaves_the_old_file_and_a_copy_the_next_run_removes() {
        let app = Killable::new(
            "disk::staging::tests::a_write_killed_at_any_step_leaves_the_old_file_and_a_copy_the_next_run_removes",
            |dir| write_whole(&dir.join("mark"), b"the whole new mark").unwrap(),
        );
        let mut left = Vec::new();
        for n in 0.. {
            let dir = tempfile::tempdir().unwrap();
            let dest = dir.path().join("mark");
            fs::write(&dest, "old").unwrap();

            if !app.run(n, dir.path()) {
                assert_eq!(fs::read(&dest).unwrap(), b"the whole new mark");
                break;
            }

            left.push(fs::read_dir(dir.path()).unwrap().count() - 1);
            assert_eq!(fs::read(&dest).unwrap(), b"old", "step {n}");
            assert!(remove_stale_staging(dir.path()).is_empty(), "step {n}");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "step {n}");
        }
        // Killed before the copy is made, half way through it, before the sync and the rename.
        assert_eq!(left, [0, 1, 1, 1]);
    }

    #[test]
    fn a_whole_copy_replaces_the_file_or_leaves_it() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (
            dir.path().join("run.json"),
            dir.path().join("run.damaged.json"),
        );
        fs::write(&from, "the list").unwrap();
        fs::write(&to, "older").unwrap();

        fail_at(Some(Step::Sync));
        let failed = copy_whole(&from, &to);
        fail_at(None);
        assert!(failed.is_err());
        assert_eq!(fs::read_to_string(&to).unwrap(), "older");

        copy_whole(&from, &to).unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "the list");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        assert!(copy_whole(&dir.path().join("missing"), &to).is_err());
        assert_eq!(fs::read_to_string(&to).unwrap(), "the list");
    }

    #[test]
    fn partial_write_preserves_previous_payload_and_allows_retry() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let dest = root.join("payload");
        let unrelated = root.join("payload.part");
        fs::write(&dest, b"good").unwrap();
        fs::write(&unrelated, b"untouched").unwrap();

        let error = write_streamed(&dest, |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("injected write failure"))
        });
        assert!(error.is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"good");
        assert_eq!(fs::read(&unrelated).unwrap(), b"untouched");
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);

        write_whole(&dest, b"new").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new");
        assert_eq!(fs::read(&unrelated).unwrap(), b"untouched");
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    }

    #[test]
    fn failed_commit_preserves_destination_and_cleans_staging() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let dest = root.join("existing-directory");
        fs::create_dir(&dest).unwrap();
        let sentinel = dest.join("keep");
        fs::write(&sentinel, b"untouched").unwrap();

        assert!(write_whole(&dest, b"new payload").is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"untouched");
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    }

    #[test]
    fn files_flushed_on_threads_say_each_how_it_went_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = (0..40).map(|i| dir.path().join(format!("{i}"))).collect();
        for path in paths.iter().filter(|p| !p.ends_with("7")) {
            fs::write(path, "x").unwrap();
        }
        let paths: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();

        for threads in [1, 4, 16, 64] {
            let done = flush_all(&paths, threads);

            let failed: Vec<usize> = (0..done.len()).filter(|&i| done[i].is_err()).collect();
            assert_eq!(failed, [7], "{threads} threads");
        }
        assert!(flush_all(&[], 16).is_empty());
    }

    /// Each flush is a step a test can cut off, counted in order whatever thread does it: the
    /// file cut off, alone, fails.
    #[test]
    fn copies_flushed_together_are_only_renamed_unless_written_to_again() {
        let dir = tempfile::tempdir().unwrap();
        let places = [dir.path().join("a"), dir.path().join("b")];
        let mut copies = places.each_ref().map(|p| Staged::new(p).unwrap());
        for copy in &mut copies {
            copy.file().unwrap().write_all(b"whole").unwrap();
        }

        let done = flush_staged(&mut copies.each_mut(), 4);
        assert!(done.iter().all(Result::is_ok), "{done:?}");
        let [a, mut b] = copies;
        b.file().unwrap().set_len(3).unwrap();

        // With every flush failing, only the copy changed since is refused.
        fail_at(Some(Step::Sync));
        let placed = (a.commit(), b.commit());
        fail_at(None);

        assert!(placed.0.is_ok() && placed.1.is_err(), "{placed:?}");
        assert_eq!(fs::read(&places[0]).unwrap(), b"whole");
        let left: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "{left:?}");
    }

    #[test]
    fn a_flush_cut_off_fails_that_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = (0..5).map(|i| dir.path().join(format!("{i}"))).collect();
        for path in &paths {
            fs::write(path, "x").unwrap();
        }
        let paths: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();

        for n in 0..5 {
            let (done, cut) = cut_off(n, After::Works, || flush_all(&paths, 4));

            assert!(cut);
            let failed: Vec<usize> = (0..done.len()).filter(|&i| done[i].is_err()).collect();
            assert_eq!(failed, [n]);
        }
    }

    #[test]
    fn a_file_in_an_unfinished_folder_is_written_whole_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        let mut files = Unfinished::new(dir.path());
        fail_at(Some(Step::Reserve));
        let failed = files.write(&path, |f| f.write_all(b"photo"));
        fail_at(None);
        assert!(failed.is_err() && !path.exists());
        let failed = files.write(&path, |f| {
            f.write_all(b"pho")?;
            Err::<(), _>(io::Error::other("cut off"))
        });
        assert!(failed.is_err() && !path.exists());

        files.write(&path, |f| f.write_all(b"photo")).unwrap();
        files.flush().unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"photo");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(files.write(&path, |f| f.write_all(b"other")).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"photo");
    }

    #[test]
    fn a_flush_that_fails_in_an_unfinished_folder_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = |n: usize| dir.path().join(format!("{n}.jpg"));
        let mut files = Unfinished::new(dir.path());
        for n in 0..4 {
            files.write(&path(n), |f| f.write_all(b"photo")).unwrap();
        }

        let (flushed, cut) = cut_off(2, After::Works, || files.flush());

        assert!(cut);
        assert_eq!(flushed.unwrap_err().0, path(2));
    }

    #[test]
    fn files_in_an_unfinished_folder_wait_for_their_flush_up_to_64_mb() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = Unfinished::new(dir.path());
        // Only their length is set, so nothing much is written.
        for (n, waiting) in [(0, 1), (1, 0), (2, 1)] {
            let path = dir.path().join(format!("{n}.mp4"));
            files.write(&path, |f| f.set_len(40 << 20)).unwrap();

            files.flush_when_full().unwrap();

            assert_eq!(files.waiting.len(), waiting, "{n}");
        }
        files.flush().unwrap();
        assert!(files.waiting.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_never_takes_the_name_of_another_even_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        never_over_another(dir.path());
    }

    /// A folder renamed in `dir` to a name that is taken is refused, in any capitals, and both
    /// stay as they were; to a free name it goes with what it holds.
    #[cfg(windows)]
    fn never_over_another(dir: &Path) {
        let (from, there) = (dir.join("from"), dir.join("there"));
        fs::create_dir(&from).unwrap();
        fs::write(from.join("a.jpg"), "photo").unwrap();
        fs::create_dir(&there).unwrap();

        for taken in ["there", "THERE"] {
            let refused = rename_new_folder(&from, &dir.join(taken)).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists, "{taken}");
        }
        assert_eq!(fs::read_dir(&there).unwrap().count(), 0);
        rename_new_folder(&from, &dir.join("free")).unwrap();

        assert!(!from.exists());
        assert_eq!(fs::read(dir.join("free/a.jpg")).unwrap(), b"photo");
    }

    /// Set `PB_EXFAT_DIR` to a folder on a FAT32 or exFAT drive; without it the test checks
    /// nothing.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs a FAT32 or exFAT drive: set PB_EXFAT_DIR"]
    fn a_folder_on_a_drive_never_takes_the_name_of_another() {
        let Some(drive) = std::env::var_os("PB_EXFAT_DIR") else {
            eprintln!("PB_EXFAT_DIR is not set: nothing checked");
            return;
        };
        let dir = tempfile::tempdir_in(drive).unwrap();
        never_over_another(dir.path());
        println!("a taken name was refused, a free one was given");
    }

    #[test]
    fn never_reuses_an_existing_name() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.txt");
        let first = Staged::new(&dest).unwrap();
        let second = Staged::new(&dest).unwrap();
        assert_ne!(first.path(), second.path());
    }

    /// Timing runs: `cargo speed`. Each set of files goes in a fresh folder.
    mod speed {
        use super::*;
        use std::io::Read as _;
        use std::time::{Duration, Instant};

        const FILES: usize = 2_000;

        fn ms_per_file(took: Duration) -> f64 {
            took.as_secs_f64() * 1000.0 / FILES as f64
        }

        /// Saving 4 KiB files the safe way (written beside, flushed, renamed) against a plain
        /// write.
        #[test]
        #[ignore = "timing run"]
        fn small_files_written_safely_and_plainly() {
            let (safe, plain) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let block = [7u8; 4096];

            let started = Instant::now();
            for i in 0..FILES {
                write_whole(&safe.path().join(format!("{i}.jpg")), &block).unwrap();
            }
            let safely = started.elapsed();
            let started = Instant::now();
            for i in 0..FILES {
                fs::write(plain.path().join(format!("{i}.jpg")), block).unwrap();
            }
            let plainly = started.elapsed();

            println!(
                "small: 4 KiB files: write_whole {:.2} ms, fs::write {:.2} ms per file ({FILES} each)",
                ms_per_file(safely),
                ms_per_file(plainly)
            );
        }

        /// Flushing fresh 4 KiB files to the drive, shared out over 1, 4, 8 and 16 threads.
        /// The files are written first; only the flushes are timed.
        #[test]
        #[ignore = "timing run"]
        fn fresh_files_flushed_on_threads() {
            for threads in [1, 4, 8, 16] {
                let dir = tempfile::tempdir().unwrap();
                let files: Vec<File> = (0..FILES)
                    .map(|i| {
                        let mut file = File::create(dir.path().join(format!("{i}.jpg"))).unwrap();
                        file.write_all(&[7u8; 4096]).unwrap();
                        file
                    })
                    .collect();

                let started = Instant::now();
                std::thread::scope(|s| {
                    for part in files.chunks(FILES.div_ceil(threads)) {
                        s.spawn(move || part.iter().for_each(|f| f.sync_all().unwrap()));
                    }
                });
                let took = started.elapsed();

                println!(
                    "psync: {threads:>2} threads: {:.3} ms per file ({FILES} files)",
                    ms_per_file(took)
                );
            }
        }

        /// The least a small file can cost on this drive with nothing of the app around it.
        /// Every backed-up file must be made new, written, flushed, closed and renamed into its
        /// place; this does each step for 8,000 files of 4 KiB, one step for all of them before
        /// the next, as the app does, and times each step. Then each file is read back whole
        /// (opened, read, closed), as Verify must. Two layouts: the files one folder after
        /// another and staged in other folders, as a backup's batches are; and spread over 8
        /// folders at once and staged beside their places. On 1 and 16 threads, in a fresh
        /// folder each time, so Defender sees new files. `docs/plans/17-speed-limits.md` uses it.
        #[test]
        #[ignore = "timing run"]
        fn floor_of_a_small_file() {
            use std::sync::Mutex;
            const N: usize = 8_000;
            let per = |took: Duration| took.as_secs_f64() * 1000.0 / N as f64;
            let block = [7u8; 4096];
            // Runs `each(i)` for every file number, shared out over `threads`.
            let on = |threads: usize, each: &(dyn Fn(usize) + Sync)| {
                let next = AtomicUsize::new(0);
                let started = Instant::now();
                std::thread::scope(|s| {
                    for _ in 0..threads {
                        s.spawn(|| {
                            loop {
                                let i = next.fetch_add(1, Ordering::Relaxed);
                                if i >= N {
                                    break;
                                }
                                each(i);
                            }
                        });
                    }
                });
                started.elapsed()
            };
            for spread in [false, true] {
                for threads in [1, 16] {
                    let dir = tempfile::tempdir().unwrap();
                    // Where file `i` is staged ("stage"), placed or written plainly.
                    let at = |what: &str, i: usize| {
                        let (what, part) = match what {
                            "stage" if spread => ("place", ".part"),
                            _ => (what, ""),
                        };
                        let folder = if spread { i % 8 } else { i / 1000 };
                        dir.path()
                            .join(format!("{what}{folder}"))
                            .join(format!("{i}.jpg{part}"))
                    };
                    for i in 0..8 {
                        for what in ["stage", "place", "plain"] {
                            let first = if spread { i } else { i * 1000 };
                            fs::create_dir_all(at(what, first).parent().unwrap()).unwrap();
                        }
                    }
                    let open: Vec<Mutex<Option<File>>> = (0..N).map(|_| Mutex::new(None)).collect();
                    let written = on(threads, &|i| {
                        let mut file = File::create_new(at("stage", i)).unwrap();
                        file.write_all(&block).unwrap();
                        *open[i].lock().unwrap() = Some(file);
                    });
                    let flushed = on(threads, &|i| {
                        open[i]
                            .lock()
                            .unwrap()
                            .as_ref()
                            .unwrap()
                            .sync_all()
                            .unwrap();
                    });
                    let closed = on(threads, &|i| drop(open[i].lock().unwrap().take()));
                    let renamed = on(threads, &|i| {
                        fs::rename(at("stage", i), at("place", i)).unwrap()
                    });
                    let plain = on(threads, &|i| {
                        let mut file = File::create_new(at("plain", i)).unwrap();
                        file.write_all(&block).unwrap();
                    });
                    let read = on(threads, &|i| {
                        let mut file = File::open(at("place", i)).unwrap();
                        let mut got = Vec::with_capacity(4096);
                        file.read_to_end(&mut got).unwrap();
                        assert_eq!(got.len(), 4096);
                    });
                    let layout = if spread {
                        "8 folders at once, staged beside"
                    } else {
                        "a folder at a time, staged apart"
                    };
                    println!(
                        "floor: {layout}, {threads:>2} threads, ms per file: new+write {:.3}, flush {:.3}, close {:.3}, rename {:.3}: all {:.3}; plain new+write+close {:.3}; open+read+close {:.4}",
                        per(written),
                        per(flushed),
                        per(closed),
                        per(renamed),
                        per(written + flushed + closed + renamed),
                        per(plain),
                        per(read)
                    );
                }
            }
        }
    }

    #[test]
    fn a_new_copy_never_takes_a_name_that_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let (taken, free) = (dir.path().join("taken.txt"), dir.path().join("free.txt"));
        fs::write(&taken, "theirs").unwrap();
        let staged = |dest: &Path| {
            let mut s = Staged::new(dest).unwrap();
            s.file().unwrap().write_all(b"ours").unwrap();
            s
        };

        let e = staged(&taken).commit_new().unwrap_err();
        staged(&free).commit_new().unwrap();

        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&taken).unwrap(), "theirs");
        assert_eq!(fs::read_to_string(&free).unwrap(), "ours");
        // No staging file is left beside them.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
