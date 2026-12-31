//! Copying files from the phone into the backup without ever leaving half a file under a real
//! name. Each file is pulled into the backup's staging folder (`pulling`) first; only a whole
//! file takes its place, and only once the older copy has moved into history.

use crate::backup::Job;
use crate::backup::listing::parse_stat;
use crate::backup::local::{pulling, pulling_next, system_time};
use crate::disk::{BackupRel, BackupRoot, Staged};
use crate::job::{JobError, Msg, hold_phone};
use crate::password::crypt;
use crate::phone::{Device, Landed, Listed};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What a pull did.
#[derive(Default)]
pub(crate) struct Pulled {
    /// Jobs whose file arrived whole and took its place.
    pub(crate) arrived: Vec<Job>,
    /// Files tried that did not arrive, as "phone path -> path here: why".
    pub(crate) errors: Vec<String>,
    /// Files that took their place and could not be taken back when another piece of their
    /// app could not: the new copy may be there, so the older copy's sum is not.
    pub(crate) not_put_back: Vec<PathBuf>,
    /// Set when the pull ended early: Stop, or the phone was unplugged.
    pub(crate) stop: Option<JobError>,
}

/// A job whose file took its place, with the SHA-256 of its copy when that was made as the copy
/// was written, as a sealed copy's is.
pub(crate) type Arrived = (Job, Option<String>);

/// Most files in one `adb pull`, so progress moves inside a big Camera folder.
const BATCH: usize = 200;
/// Most characters of phone paths in one `adb pull`, well under Windows' 32,767 per command line.
const BATCH_CHARS: usize = 20_000;
/// A folder with fewer files than this shares its pulls with other such folders. A pull costs the
/// phone a program or two, however few files it brings, so a pull a folder is most of the time a
/// phone with thousands of small folders takes; past this many files it is little.
const FEW: usize = 50;

/// Why a file that arrived whole is still not kept.
pub(crate) const CHANGED: &str = "changed on the phone while copying; it will be copied next time";
pub(crate) const UNCHECKED: &str =
    "the phone did not say whether it changed while copying; it will be copied next time";
const PIECE_FAILED: &str =
    "another piece of this app did not arrive, so the older pieces were kept together";
const PIECE_PUT_BACK: &str =
    "another piece of this app could not take its place, so the older pieces were put back";
const PIECE_NOT_PUT_BACK: &str = "another piece of this app could not take its place, and this \
     piece's older copy could not be put back: it is in this run's history";

/// What [`pull`]'s `keep` does with an older copy in the backup.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Keep {
    /// Keeps it in history; a new copy is then renamed over it, so it stays in place until then.
    Replaced,
    /// Moves it out of the latest folder into history.
    Removed,
    /// Puts back the copy this run kept in history, when what was to take its place could not.
    /// Nothing to do when the run kept none.
    PutBack,
}

/// Copies `jobs` with one pull per batch of files from one folder (one per file is far slower), or
/// from many folders when each has only a few. The pieces of one app (a folder under `apps`) go
/// together: they take their place only when every one arrived, so an app is never left with old
/// and new pieces mixed. After each pull the phone is asked again for each file's size and time,
/// and a file that changed while it was copied is not kept.
/// `ahead` hears of each batch's files that arrived whole before any of them takes its place,
/// so their record can be on the drive before the backup changes. `keep(old, how)` keeps
/// an older copy in history, or puts it back, as [`Keep`] says. False leaves the old one and
/// the new copy is dropped. `each` hears of the jobs that arrived after every pull, each with the
/// SHA-256 of its copy when that was made as the copy was written. A job with a `.pbenc` path
/// is sealed with `seal` as it takes its place, and hashed as it is sealed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pull(
    phone: &dyn Device,
    jobs: Vec<Job>,
    root: &Path,
    seal: Option<&crypt::Key>,
    ahead: &dyn Fn(&[&Job]),
    keep: &dyn Fn(&Path, Keep) -> bool,
    report: &dyn Fn(Msg),
    each: &dyn Fn(&[Arrived]),
) -> Pulled {
    let total = jobs.len();
    // Two staging folders taking turns: the next unit comes from the phone into one while the
    // unit in the other takes its place.
    let stages = [pulling(root), pulling_next(root)];
    let threads = crate::disk::flush_threads(root);
    let units = group(jobs, root);
    let mut out = Pulled::default();
    let done = std::cell::Cell::new(0);
    // Says which unit is coming from the phone now, after how many files.
    let announce = |unit: &Unit| {
        report(Msg::Progress {
            done: done.get(),
            total,
            now: unit.now.clone(),
        });
        done.set(usize::saturating_add(done.get(), unit.jobs.len()));
    };
    // Places a unit's files that came whole and unchanged (`ready`). False when the pull must
    // end: the phone is gone or stopped.
    let place = |unit: &Unit, ready: Vec<Ready<'_>>, out: &mut Pulled| -> bool {
        // Every copy that takes its place as it is is flushed to the drive before any does, as
        // many at once as the drive gains from. One that could not be flushed never takes its
        // place. A sealed copy is flushed as it is sealed, beside its place. A copy this app
        // wrote itself is flushed through the handle it was written with, not opened again.
        let (mut ready, open): (Vec<_>, Vec<_>) = ready
            .into_iter()
            .map(|(job, at, landed)| match landed {
                Some(Landed { file, sum }) => ((job, at, Some(sum)), Some(file)),
                None => ((job, at, None), None),
            })
            .unzip();
        let copies = ready
            .iter()
            .zip(open)
            .map(|((job, at, _), open)| (at.as_path(), job.local.as_path(), open))
            .collect();
        let mut flushed = crate::store::flush_unsealed(copies, threads).into_iter();
        ready.retain(|(job, at, _)| {
            let why = match flushed.next() {
                Some(Ok(())) => return true,
                Some(Err(e)) => e.to_string(),
                None => "it was not flushed to the drive".into(),
            };
            let _ = fs::remove_file(at);
            out.errors.push(failure(job, &why));
            false
        });
        if unit.together && ready.len() < unit.jobs.len() {
            out.errors
                .extend(ready.drain(..).map(|(job, ..)| failure(job, PIECE_FAILED)));
        }
        if !ready.is_empty() {
            ahead(&ready.iter().map(|(job, ..)| *job).collect::<Vec<_>>());
        }
        let mut arrived = Vec::new();
        // Each piece placed, and whether the backup had an older copy of it.
        let mut placed = Vec::new();
        for (job, at, pulled_sum) in ready {
            let there = fs::symlink_metadata(&job.local);
            let existed = there.is_ok();
            let linked = there.is_ok_and(|m| m.file_type().is_symlink());
            let dir = job.local.parent().unwrap_or(root);
            // The folders on the way are looked at again for every file, not once a batch: a
            // link swapped in while the batch takes its place would lead the later files out.
            let free = crate::disk::plainly_below(root, &job.local)
                && !linked
                && crate::disk::no_link_below(root, dir);
            let placed_now = match free {
                true => take_place(&at, job, seal, keep),
                false => Err(crate::disk::LINK_IN_THE_WAY.to_string()),
            };
            if placed_now.is_err() {
                let _ = fs::remove_file(&at);
            }
            match placed_now {
                // A sealed copy gives the sum of its sealed bytes; a plain one keeps the sum
                // its bytes were given as they came from the phone, if they came that way.
                Ok(sum) => {
                    arrived.push((job.clone(), sum.or(pulled_sum)));
                    placed.push((job, existed));
                }
                Err(e) => out.errors.push(failure(job, &e)),
            }
        }
        // A piece of an app that could not take its place: the pieces placed go back to their
        // older copies, so the app is never left with old and new pieces mixed.
        if unit.together && arrived.len() < unit.jobs.len() {
            arrived.clear();
            for (job, existed) in placed {
                let why = if undo_place(job, existed, keep) {
                    PIECE_PUT_BACK
                } else {
                    out.not_put_back.push(job.local.clone());
                    out.not_put_back.push(crate::store::plain_path(&job.local));
                    PIECE_NOT_PUT_BACK
                };
                out.errors.push(failure(job, why));
            }
        }
        each(&arrived);
        let all = arrived.len() == unit.jobs.len();
        out.arrived.extend(arrived.into_iter().map(|(job, _)| job));
        // A file that did not arrive may mean the phone is gone: then every later pull fails too.
        if !all && let Some(why) = phone.interrupted() {
            out.stop = Some(why);
            return false;
        }
        true
    };
    // A unit still coming when the pull ends early is waited for as the scope ends; what it
    // brought is not used.
    std::thread::scope(|s| {
        // The unit the phone is sending while the one before it takes its place: what `bring`
        // gave, or None when Stop came first.
        let mut coming: Option<std::thread::ScopedJoinHandle<'_, Option<Brought>>> = None;
        for (i, (unit, stage)) in units.iter().zip(stages.iter().cycle()).enumerate() {
            // A unit that came while the one before it took its place was announced then.
            let came = coming
                .take()
                .map(|it| it.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
            if let Some(why) = hold_phone(phone) {
                out.stop = Some(why);
                break;
            }
            if came.is_none() {
                announce(unit);
            }
            let brought = came.flatten();
            let (pulled, now) = match brought.unwrap_or_else(|| bring(phone, &unit.jobs, stage)) {
                Ok(brought) => brought,
                Err(e) => {
                    let why = format!("the folder for new copies could not be used ({e})");
                    out.errors
                        .extend(unit.jobs.iter().map(|j| failure(j, &why)));
                    continue;
                }
            };
            let mut ready = Vec::new();
            for (job, (at, landed)) in unit.jobs.iter().zip(pulled) {
                match arrived_whole(&at, job).and_then(|()| now.unchanged(job)) {
                    Ok(()) => ready.push((job, at, landed)),
                    Err(e) => {
                        drop(landed);
                        let _ = fs::remove_file(&at);
                        out.errors.push(failure(job, &e));
                    }
                }
            }
            // The next unit comes from the phone while this one takes its place, into the other
            // staging folder: the phone and this computer's drive then work at the same time.
            // Not when a file of this unit did not come and the phone is gone or stopped: then
            // no pull starts after it, as before.
            let then = i.saturating_add(1);
            if let (Some(next), Some(next_stage)) = (units.get(then), stages.get(then % 2))
                && (ready.len() == unit.jobs.len() || phone.interrupted().is_none())
            {
                announce(next);
                // The thread works for the same job, so it sees its Stop and Pause.
                let cancel = crate::job::Cancel::current();
                coming = Some(s.spawn(move || {
                    let _job = cancel.enter();
                    hold_phone(phone)
                        .is_none()
                        .then(|| bring(phone, &next.jobs, next_stage))
                }));
            }
            if !place(unit, ready, &mut out) {
                break;
            }
        }
    });
    for stage in &stages {
        let _ = fs::remove_dir_all(stage);
    }
    report(Msg::Progress {
        done: done.get(),
        total,
        now: String::new(),
    });
    out
}

fn failure(job: &Job, why: &str) -> String {
    format!("{} -> {}: {why}", job.remote, job.local.display())
}

/// The file name a phone path has.
fn phone_name(remote: &str) -> &str {
    remote.rsplit('/').next().unwrap_or(remote)
}

/// True when adb, which names a pulled file after the phone's file, gives it its backup name.
fn same_name(job: &Job) -> bool {
    let name = crate::store::plain_path(&job.local);
    name.file_name().and_then(|n| n.to_str()) == Some(phone_name(&job.remote))
}

/// Files pulled and checked in one step.
struct Unit {
    jobs: Vec<Job>,
    /// The pieces of one app: they take their place all together or not at all.
    together: bool,
    /// What the progress line names.
    now: String,
}

/// `jobs` in the steps they are pulled in: the files of one folder in batches, those of folders
/// with only a few and files renamed for Windows together in batches, and the pieces of each app
/// all in one step.
fn group(jobs: Vec<Job>, root: &Path) -> Vec<Unit> {
    let apps_dir = root.at(&BackupRel::fixed("apps"));
    let shown = |dir: &Path| dir.strip_prefix(root).unwrap_or(dir).display().to_string();
    let mut apps: BTreeMap<PathBuf, Vec<Job>> = BTreeMap::new();
    let mut batches: BTreeMap<PathBuf, Vec<Job>> = BTreeMap::new();
    let mut renamed = Vec::new();
    for job in jobs {
        match job.local.parent() {
            Some(dir) if dir.parent() == Some(apps_dir.as_path()) => {
                apps.entry(dir.to_path_buf()).or_default().push(job)
            }
            Some(dir) if same_name(&job) => batches.entry(dir.to_path_buf()).or_default().push(job),
            _ => renamed.push(job),
        }
    }
    let mut units = Vec::new();
    // The jobs are moved into their batches, not copied: a big backup's are tens of MB.
    let mut few = Vec::new();
    let mut whole = Vec::new();
    for jobs in batches.into_values() {
        match jobs.len() < FEW {
            true => few.extend(jobs),
            false => whole.push(jobs),
        }
    }
    few.extend(renamed);
    whole.push(few);
    for jobs in whole {
        let sizes: Vec<usize> = split(&jobs).iter().map(|b| b.len()).collect();
        let mut jobs = jobs.into_iter();
        for size in sizes {
            let jobs: Vec<Job> = jobs.by_ref().take(size).collect();
            units.push(Unit {
                now: shown(&shared_folder(&jobs)),
                jobs,
                together: false,
            });
        }
    }
    for (dir, jobs) in apps {
        units.push(Unit {
            jobs,
            together: true,
            now: shown(&dir),
        });
    }
    units
}

/// The folder in the backup that all of `jobs` go to, or the one every folder of theirs is below.
fn shared_folder(jobs: &[Job]) -> PathBuf {
    let mut dirs = jobs.iter().filter_map(|j| j.local.parent());
    let mut shared = dirs.next().unwrap_or(Path::new(""));
    for dir in dirs {
        while !dir.starts_with(shared) {
            shared = shared.parent().unwrap_or(Path::new(""));
        }
    }
    shared.to_path_buf()
}

/// `jobs` cut into batches of at most `BATCH` files and `BATCH_CHARS` characters of paths. A
/// batch holds at least one file, however long its path.
fn split<J: std::borrow::Borrow<Job>>(jobs: &[J]) -> Vec<&[J]> {
    let mut out = Vec::new();
    let mut rest = jobs;
    while !rest.is_empty() {
        let (mut take, mut len) = (0, 0usize);
        for job in rest.iter().take(BATCH) {
            let path = job.borrow().remote.len();
            if take > 0 && len.saturating_add(path) >= BATCH_CHARS {
                break;
            }
            len = len.saturating_add(path).saturating_add(3);
            take = usize::saturating_add(take, 1);
        }
        let Some((batch, next)) = rest.split_at_checked(take) else {
            break;
        };
        out.push(batch);
        rest = next;
    }
    out
}

/// Makes the staging folder `tmp` new and empty. A folder that cannot be emptied, as when
/// Windows still holds a file in it open, is an error: an old file left there must never be
/// taken for a new download.
fn fresh_stage(tmp: &Path) -> io::Result<()> {
    match fs::remove_dir_all(tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    fs::create_dir_all(tmp)?;
    if fs::read_dir(tmp)?.next().is_some() {
        return Err(io::Error::other("an older file is still in it"));
    }
    Ok(())
}

/// A unit's files as they came from the phone: where each landed, and what the phone said of
/// them right after.
type Brought = io::Result<(Vec<(PathBuf, Option<Landed>)>, SecondLook)>;

/// A file that came whole and unchanged, ready to take its place: its job, where it landed, and
/// the open copy with its sum when this app wrote it itself.
type Ready<'a> = (&'a Job, PathBuf, Option<Landed>);

/// Brings `jobs` from the phone into the staging folder `stage`, made new and empty first, and
/// asks the phone again for each file's size and time.
fn bring(phone: &dyn Device, jobs: &[Job], stage: &Path) -> Brought {
    fresh_stage(stage)?;
    let pulled = fetch(phone, jobs, stage)?;
    Ok((pulled, second_look(phone, jobs)))
}

/// What the phone is asked for `job`: its file, with the size and time the listing gave.
fn listed(job: &Job) -> Listed<'_> {
    Listed {
        remote: &job.remote,
        size: job.size,
        mtime: job.mtime,
    }
}

/// Pulls `jobs` into the empty staging folder `tmp` and returns where each one landed (if it
/// came), with its open copy and sum when this app wrote it itself. Files of one folder: those adb
/// names right in one pull, each other file alone. Files of many: all in one, each under its number
/// in `jobs`, so two of the same name never meet.
fn fetch(
    phone: &dyn Device,
    jobs: &[Job],
    tmp: &Path,
) -> io::Result<Vec<(PathBuf, Option<Landed>)>> {
    let one = |i: usize| tmp.at(&BackupRel::fixed("one").numbered('-', i));
    let folder = |j: &Job| j.local.parent().map(Path::to_path_buf);
    let first = jobs.first().and_then(folder);
    if jobs.iter().any(|j| folder(j) != first) {
        let listed: Vec<Listed> = jobs.iter().map(listed).collect();
        let to: Vec<PathBuf> = (0..jobs.len()).map(one).collect();
        let came = phone.pull_apart(&listed, &to);
        return Ok(to.into_iter().zip(came).collect());
    }
    let together: Vec<&Job> = jobs.iter().filter(|j| same_name(j)).collect();
    let batch = tmp.at(&BackupRel::fixed("batch"));
    let in_batch = together.len() > 1;
    // What this app wrote itself, by phone path: a batch holds one folder's files, so each
    // path is there once.
    let mut landed: HashMap<&str, Landed> = HashMap::new();
    if in_batch {
        fs::create_dir_all(&batch)?;
        for part in split(&together) {
            // With the size and time the listing gave, so a phone that sends small files in
            // one stream can check each against them.
            let listed: Vec<Listed> = part.iter().map(|j| listed(j)).collect();
            let came = phone.pull_listed(&listed, &batch);
            landed.extend(
                listed
                    .into_iter()
                    .zip(came)
                    .filter_map(|(f, l)| Some((f.remote, l?))),
            );
        }
    }
    let mut at = Vec::with_capacity(jobs.len());
    for (i, job) in jobs.iter().enumerate() {
        // A name that is not one a backup can hold is never in the batch, as only files keeping
        // their phone's name are, and those names were checked when they were given out.
        let in_this = (in_batch && same_name(job))
            .then(|| BackupRel::new(phone_name(&job.remote)))
            .flatten();
        if let Some(name) = in_this {
            at.push((batch.at(&name), landed.remove(job.remote.as_str())));
        } else {
            let one = one(i);
            let came = phone.pull_landed(&[job.remote.as_str()], &one);
            at.push((one, came.into_iter().next().flatten()));
        }
    }
    Ok(at)
}

/// What the phone said of its files right after they were pulled.
struct SecondLook {
    /// Size and time by phone path.
    now: HashMap<String, (u64, i64)>,
    /// Paths the phone did not answer for.
    unanswered: HashSet<String>,
}

/// Asks the phone for the size and time of each file of `jobs`, in as few lines as fit.
fn second_look(phone: &dyn Device, jobs: &[Job]) -> SecondLook {
    let remotes: Vec<&str> = jobs.iter().map(|j| j.remote.as_str()).collect();
    let said = phone.shell_each("stat -c '%s %Y %n'", &remotes);
    let now = said
        .out
        .lines()
        .filter_map(|l| parse_stat(l.trim_end_matches('\r')))
        .map(|(size, mtime, path)| (path.to_string(), (size, mtime)))
        .collect();
    SecondLook {
        now,
        unanswered: said.unanswered.into_iter().collect(),
    }
}

impl SecondLook {
    /// Ok when the phone still lists `job`'s file with the size and time it had before the copy.
    fn unchanged(&self, job: &Job) -> Result<(), String> {
        match self.now.get(&job.remote) {
            Some(&(size, mtime)) if size == job.size && mtime == job.mtime => Ok(()),
            None if self.unanswered.contains(&job.remote) => Err(UNCHECKED.into()),
            _ => Err(CHANGED.into()),
        }
    }
}

/// Ok when the pulled file at `pulled` is whole: it has the size the phone listed.
fn arrived_whole(pulled: &Path, job: &Job) -> Result<(), String> {
    let len = fs::metadata(pulled)
        .map_err(|_| "did not arrive".to_string())?
        .len();
    if len != job.size {
        return Err(format!("arrived with {len} of {} bytes", job.size));
    }
    Ok(())
}

/// Takes back a file [`take_place`] put in its job's place: its older copy comes back from
/// history, or the file goes when the backup had none (`existed` false). False when that failed.
fn undo_place(job: &Job, existed: bool, keep: &dyn Fn(&Path, Keep) -> bool) -> bool {
    let local = if existed {
        keep(&job.local, Keep::PutBack)
    } else {
        fs::remove_file(&job.local).is_ok()
    };
    // A sealed piece may have moved a plain copy aside too.
    let plain = crate::store::plain_path(&job.local);
    local && (plain == job.local || keep(&plain, Keep::PutBack))
}

/// Puts a whole pulled file in its job's place. The older copy moves into history first; when
/// that fails the new copy is dropped. A sealed copy gives its SHA-256, made as it was written.
/// A plain `pulled` file must be flushed to the drive first ([`crate::disk::flush_all`]).
fn take_place(
    pulled: &Path,
    job: &Job,
    seal: Option<&crypt::Key>,
    keep: &dyn Fn(&Path, Keep) -> bool,
) -> Result<Option<String>, String> {
    if let Some(dir) = job.local.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // Sealed or not, asked here and not in store: the job's name says whether the backup seals
    // this file, as `store::seal_in` decided when the job was made.
    if crate::store::is_sealed(&job.local) {
        let key = seal.ok_or("the backup's password is not entered")?;
        let staged = seal_into(pulled, &job.local, key, job.mtime).map_err(|e| e.to_string());
        let _ = fs::remove_file(pulled);
        let (staged, sum) = staged?;
        // A plain copy left from before the password moves aside too, so the backup never
        // holds the file both plain and sealed.
        let plain = crate::store::plain_path(&job.local);
        if !keep(&job.local, Keep::Replaced) {
            return Err("the older copy could not be moved into history".into());
        }
        if !keep(&plain, Keep::Removed) {
            return Err(match keep(&job.local, Keep::PutBack) {
                true => "the older copy could not be moved into history".into(),
                false => "the older copy could not be moved into history, and the sealed one is in this run's history".into(),
            });
        }
        // With no sealed copy in its place, both older copies come back from history.
        return staged.commit().map(|()| Some(sum)).map_err(|e| {
            let sealed = keep(&job.local, Keep::PutBack);
            match keep(&plain, Keep::PutBack) && sealed {
                true => e.to_string(),
                false => format!("{e}; the older copy is in this run's history"),
            }
        });
    }
    // adb named the file, so it is staged in `pulling` rather than beside its place. [`pull`]
    // flushed it to the drive already, with the rest of its batch: as `Staged::commit` does,
    // before the rename.
    if !keep(&job.local, Keep::Replaced) {
        let _ = fs::remove_file(pulled);
        return Err("the older copy could not be moved into history".into());
    }
    // Antivirus can hold the new file for a moment. Without it in place, the older copy comes
    // back from history.
    crate::disk::rename_patiently(pulled, &job.local)
        .map(|()| None)
        .map_err(|e| {
            let _ = fs::remove_file(pulled);
            match keep(&job.local, Keep::PutBack) {
                true => e.to_string(),
                false => format!("{e}; the older copy is in this run's history"),
            }
        })
}

/// A sealed copy of the file at `plain`, staged beside `sealed` with the phone's time `mtime`,
/// ready to commit, with the SHA-256 of the sealed bytes, made as they were written: what
/// `checksums.sha256` lists for it, so the copy is not read again to be hashed.
pub(crate) fn seal_into(
    plain: &Path,
    sealed: &Path,
    key: &crypt::Key,
    mtime: i64,
) -> io::Result<(Staged, String)> {
    let (mut staged, sum) = crate::store::seal_staged_hashed(plain, sealed, key)?;
    if let Some(t) = system_time(mtime) {
        staged.file()?.set_modified(t)?;
    }
    Ok((staged, sum))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::job::JobError;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A phone made of files in memory, each dated `TIME` unless `times` says otherwise. After
    /// `pulls_before_stop` pulls, the next one copies only half of each file and the phone
    /// counts as stopped (or unplugged).
    pub(crate) struct FakePhone {
        pub(crate) files: HashMap<String, Vec<u8>>,
        pub(crate) times: HashMap<String, i64>,
        pub(crate) pulls_before_stop: usize,
        pub(crate) why: JobError,
        pub(crate) pulls: AtomicUsize,
        pub(crate) asked: Mutex<Vec<Vec<String>>>,
        /// How many times `shell` was asked.
        pub(crate) shells: AtomicUsize,
    }

    impl FakePhone {
        pub(crate) fn new(files: &[(&str, &str)]) -> Self {
            FakePhone {
                files: files
                    .iter()
                    .map(|(p, b)| (p.to_string(), b.as_bytes().to_vec()))
                    .collect(),
                times: HashMap::new(),
                pulls_before_stop: usize::MAX,
                why: JobError::Stopped,
                pulls: AtomicUsize::new(0),
                asked: Mutex::new(Vec::new()),
                shells: AtomicUsize::new(0),
            }
        }

        fn gone(&self) -> bool {
            self.pulls.load(Ordering::Relaxed) > self.pulls_before_stop
        }
    }

    impl Device for FakePhone {
        fn serial(&self) -> &str {
            "fake"
        }

        fn id(&self) -> String {
            "fake".into()
        }

        fn shell(&self, _: &str) -> Result<String, String> {
            self.shells.fetch_add(1, Ordering::Relaxed);
            Ok(String::new())
        }

        /// Answers `stat -c '%s %Y %n'` for the files it has, as `shell_each` sends it.
        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            let Some(paths) = line.strip_prefix("stat -c '%s %Y %n' ") else {
                return Ok(String::new());
            };
            let (paths, end) = paths.rsplit_once("; echo ").unwrap();
            let mut out = String::new();
            for p in paths.split('\'').skip(1).step_by(2) {
                if let Some(bytes) = self.files.get(p) {
                    let time = self.times.get(p).copied().unwrap_or(TIME);
                    out += &format!("{} {time} {p}\n", bytes.len());
                }
            }
            Ok(out + end + "\n")
        }

        fn pull(&self, remotes: &[&str], to: &Path) {
            self.pulls.fetch_add(1, Ordering::Relaxed);
            self.asked
                .lock()
                .unwrap()
                .push(remotes.iter().map(|r| r.to_string()).collect());
            for remote in remotes {
                let Some(bytes) = self.files.get(*remote) else {
                    continue;
                };
                let bytes = if self.gone() {
                    &bytes[..bytes.len() / 2]
                } else {
                    &bytes[..]
                };
                let at = match remotes {
                    [_] => to.to_path_buf(),
                    _ => to.join(phone_name(remote)),
                };
                fs::write(at, bytes).unwrap();
            }
        }

        fn push(&self, _: &[PathBuf], _: &str) -> Result<(), String> {
            Err("this phone only gives files".into())
        }

        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Err("this phone only gives files".into())
        }

        fn connected(&self) -> bool {
            !self.gone()
        }

        fn interrupted(&self) -> Option<JobError> {
            self.gone().then(|| self.why.clone())
        }
    }

    /// The time the fake phone gives its files.
    pub(crate) const TIME: i64 = 1_700_000_000;

    pub(crate) fn job(root: &Path, remote: &str, local: &str, size: usize) -> Job {
        Job {
            remote: remote.into(),
            size: size as u64,
            mtime: TIME,
            local: root.join(local),
        }
    }

    fn quiet(_: Msg) {}

    fn pull_all(phone: &FakePhone, jobs: Vec<Job>, root: &Path) -> Pulled {
        pull(
            phone,
            jobs,
            root,
            None,
            &|_| {},
            &|_, _| true,
            &quiet,
            &|_| {},
        )
    }

    /// Marks `root` as a backup with a password: a sealed file is bound to its place in one.
    pub(crate) fn in_a_backup_with_a_password(root: &Path) {
        fs::write(root.join(crate::password::LOCK), "{}").unwrap();
    }

    #[test]
    fn seal_into_stages_a_sealed_copy_with_the_phone_time() {
        let dir = tempfile::tempdir().unwrap();
        in_a_backup_with_a_password(dir.path());
        let k = crypt::Key::random();
        let plain = dir.path().join("pulled");
        fs::write(&plain, "photo").unwrap();
        let sealed = dir.path().join("a.jpg.pbenc");

        let (staged, sum) = seal_into(&plain, &sealed, &k, 1_700_000_000).unwrap();

        let name = staged.path().file_name().unwrap().to_string_lossy();
        assert!(crate::disk::is_staging(&name), "{name}");
        assert!(!sealed.exists());
        staged.commit().unwrap();
        assert_eq!(sum, crate::backup::sha256(&sealed).unwrap());
        assert_eq!(
            fs::metadata(&sealed).unwrap().modified().unwrap(),
            system_time(1_700_000_000).unwrap()
        );
        let bytes = crate::store::open_bytes(&k, &sealed, &fs::read(&sealed).unwrap()).unwrap();
        assert_eq!(bytes.as_slice(), b"photo");
    }

    #[test]
    fn whole_files_take_their_place_and_nothing_is_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let phone = FakePhone::new(&[("/sdcard/D/a.jpg", "aaaa"), ("/sdcard/D/b:c.txt", "bb")]);
        let jobs = vec![
            job(root, "/sdcard/D/a.jpg", "files/D/a.jpg", 4),
            job(root, "/sdcard/D/b:c.txt", "files/D/b_c.txt", 2),
        ];
        let got = pull_all(&phone, jobs, root);
        assert!(
            got.errors.is_empty() && got.stop.is_none(),
            "{:?}",
            got.errors
        );
        assert_eq!(got.arrived.len(), 2);
        assert_eq!(
            fs::read_to_string(root.join("files/D/a.jpg")).unwrap(),
            "aaaa"
        );
        assert_eq!(
            fs::read_to_string(root.join("files/D/b_c.txt")).unwrap(),
            "bb"
        );
        assert!(!pulling(root).exists());
    }

    /// A file for a pull: (phone path, path in the backup, older bytes there if any, newer bytes on
    /// the phone).
    type Newer = (
        &'static str,
        &'static str,
        Option<&'static str>,
        &'static str,
    );

    /// Files of one folder, two with an older copy in the backup and two new.
    const FOUR: [Newer; 4] = [
        (
            "/sdcard/D/a.jpg",
            "files/D/a.jpg",
            Some("old a"),
            "new a, longer",
        ),
        ("/sdcard/D/b.jpg", "files/D/b.jpg", None, "new b"),
        (
            "/sdcard/D/c.jpg",
            "files/D/c.jpg",
            Some("old c"),
            "new c, longer",
        ),
        ("/sdcard/D/d.jpg", "files/D/d.jpg", None, "new d"),
    ];

    /// Files of folders with few of them, two of the same name, which come in one pull.
    const SPREAD: [Newer; 4] = [
        (
            "/sdcard/M/One/cover.jpg",
            "files/M/One/cover.jpg",
            Some("old one"),
            "new one, longer",
        ),
        (
            "/sdcard/M/Two/cover.jpg",
            "files/M/Two/cover.jpg",
            None,
            "new two",
        ),
        (
            "/sdcard/M/Two/song.mp3",
            "files/M/Two/song.mp3",
            Some("old song"),
            "new song, longer",
        ),
        ("/sdcard/N/n.txt", "files/N/n.txt", None, "new n"),
    ];

    /// The backup `root` with the older copies of `files`.
    fn write_old(root: &Path, files: &[Newer]) {
        for (_, local, old, _) in files {
            if let Some(old) = old {
                let at = root.join(local);
                fs::create_dir_all(at.parent().unwrap()).unwrap();
                fs::write(at, old).unwrap();
            }
        }
    }

    /// Pulls `files` into `root` with a history in `root/kept`, as the app keeps one.
    fn pull_newer(root: &Path, files: &[Newer]) -> Pulled {
        let on_phone: Vec<_> = files.iter().map(|f| (f.0, f.3)).collect();
        pull_newer_from(&FakePhone::new(&on_phone), root, files)
    }

    /// Pulls `files` as [`pull_newer`] does, from a phone that sends them in one `tar` stream
    /// through the adb server.
    fn pull_newer_streamed(root: &Path, files: &[Newer]) -> Pulled {
        use crate::phone::AdbDevice;
        use crate::phone::link::{Link, tests::exe_for};
        use crate::phone::wire::fake::{FakeServer, SERIAL};
        let on_phone: Vec<_> = files.iter().map(|f| (f.0, f.3.as_bytes())).collect();
        let fake = FakeServer::start(&on_phone, true);
        let phone = AdbDevice::through(SERIAL, Link::faked(fake.server(), exe_for(&fake)));
        let got = pull_newer_from(&phone, root, files);
        let lines = fake.lines.lock().unwrap();
        let streams = lines.iter().filter(|l| l.starts_with("tar -cf -")).count();
        assert_eq!(streams, 1, "the files were not sent in one stream");
        got
    }

    /// Pulls `files` from `phone` into `root`, as [`pull_newer`] says.
    fn pull_newer_from(phone: &dyn Device, root: &Path, files: &[Newer]) -> Pulled {
        let jobs = files
            .iter()
            .map(|(remote, local, _, new)| job(root, remote, local, new.len()))
            .collect();
        let kept = root.join("kept");
        let keep = |p: &Path, how: Keep| {
            let at = kept.join(p.strip_prefix(root).unwrap());
            match how {
                Keep::Replaced => {
                    fs::create_dir_all(at.parent().unwrap()).unwrap();
                    !p.exists() || fs::copy(p, &at).is_ok()
                }
                Keep::Removed => true,
                Keep::PutBack => !at.exists() || fs::rename(&at, p).is_ok(),
            }
        };
        pull(phone, jobs, root, None, &|_| {}, &keep, &quiet, &|_| {})
    }

    /// Each file of `files` in `root` is its older copy (or not there, when it had none), or
    /// the whole new one. Returns how many are new.
    fn each_old_or_whole_and_new(root: &Path, files: &[Newer], at: &str) -> usize {
        let mut new = 0;
        for &(_, local, old, whole) in files {
            match (fs::read_to_string(root.join(local)).ok(), old) {
                (Some(now), _) if now == whole => new += 1,
                (Some(now), Some(old)) => assert_eq!(now, old, "{local}, {at}"),
                (now, old) => assert_eq!(now.as_deref(), old, "{local}, {at}"),
            }
        }
        new
    }

    /// Runs `operation` with a fault at every step, alone or with every step after it, as a
    /// full drive or an unplugged one makes it. Each file is then its older copy or the whole
    /// new one, only a file the operation says arrived is new, and a clean run stops after
    /// `steps` steps with every file new. `check` sees each cut-off run.
    fn cut_off_every_step(
        files: &[Newer],
        operation: impl Fn(&Path, &[Newer]) -> Pulled,
        steps: usize,
        mut check: impl FnMut(crate::disk::After, usize, &str),
    ) {
        use crate::disk::{After, cut_off};
        for after in [After::Works, After::Fails] {
            for n in 0.. {
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path();
                write_old(root, files);
                let at = format!("step {n}, {after:?}");

                let (got, cut) = cut_off(n, after, || operation(root, files));

                let new = each_old_or_whole_and_new(root, files, &at);
                assert_eq!(new, got.arrived.len(), "{at}");
                assert!(!pulling(root).exists(), "{at}");
                if !cut {
                    assert_eq!(new, files.len());
                    assert_eq!(n, steps, "{at}");
                    break;
                }
                check(after, new, &at);
            }
        }
    }

    /// Kills `operation` in a process of its own at every step, as a crash would end it: each
    /// file is its older copy or the whole new one, and the next backup removes the staging
    /// folder it left. A clean run stops after `steps` steps with every file new.
    fn killed_at_every_step(
        files: &[Newer],
        operation: impl Fn(&Path, &[Newer]) -> Pulled,
        steps: usize,
        test: &'static str,
    ) {
        let app = crate::disk::Killable::new(test, |root| {
            let _ = operation(root, files);
        });
        app.each_step(
            Some(steps),
            0,
            |_| {
                let dir = tempfile::tempdir().unwrap();
                write_old(dir.path(), files);
                dir
            },
            |dir| dir.path(),
            |n, dir, killed| {
                let root = dir.path();
                let new = each_old_or_whole_and_new(root, files, &format!("step {n}"));
                crate::backup::local::remove_stale_pulling(root);
                let left: Vec<_> = fs::read_dir(root)
                    .unwrap()
                    .map(|e| e.unwrap().file_name())
                    .filter(|n| n != "files" && n != "kept")
                    .collect();
                assert!(left.is_empty(), "step {n}: {left:?}");
                if !killed {
                    assert_eq!(new, files.len());
                    assert_eq!(n, steps);
                }
                killed
            },
        );
    }

    /// Each step of a pull fails in turn, alone or with every step after it, as a full drive
    /// or an unplugged one makes it: a flush among them. Each file is then its older copy or
    /// the whole new one, and only a file the pull says arrived is new.
    #[test]
    fn a_pull_cut_off_at_any_step_leaves_each_file_old_or_whole_and_new() {
        cut_off_every_step(&FOUR, pull_newer, 2 * FOUR.len(), |after, new, at| {
            if after == crate::disk::After::Works {
                assert_eq!(new, FOUR.len() - 1, "{at}");
            }
        });
    }

    /// A pull killed at any step, as a crash would end it: each file is its older copy or the
    /// whole new one, and the next backup removes the staging folder it left.
    #[test]
    fn a_pull_killed_at_any_step_leaves_each_file_old_or_whole_and_new() {
        killed_at_every_step(
            &FOUR,
            pull_newer,
            2 * FOUR.len(),
            "backup::pull::tests::a_pull_killed_at_any_step_leaves_each_file_old_or_whole_and_new",
        );
    }

    /// The same for small files that come in one `tar` stream: each step of the pull fails in
    /// turn, alone or with every step after it, a new file in the staging folder among them.
    /// Each file is then its older copy or the whole new one, and only a file the pull says
    /// arrived is new. A copy that a failed step spoiled is made again alone.
    #[test]
    fn a_streamed_pull_cut_off_at_any_step_leaves_each_file_old_or_whole_and_new() {
        cut_off_every_step(&FOUR, pull_newer_streamed, 3 * FOUR.len(), |_, _, _| {});
    }

    /// The same, killed at any step as a crash would end it.
    #[test]
    fn a_streamed_pull_killed_at_any_step_leaves_each_file_old_or_whole_and_new() {
        killed_at_every_step(
            &FOUR,
            pull_newer_streamed,
            3 * FOUR.len(),
            "backup::pull::tests::a_streamed_pull_killed_at_any_step_leaves_each_file_old_or_whole_and_new",
        );
    }

    /// The same for files of several folders that come in one stream, two of them with the same
    /// name: each is its own older copy or its own whole new one, never another's.
    #[test]
    fn a_pull_of_small_folders_cut_off_at_any_step_leaves_each_file_old_or_whole_and_new() {
        cut_off_every_step(&SPREAD, pull_newer_streamed, 3 * SPREAD.len(), |_, _, _| {});
    }

    /// The same, killed at any step as a crash would end it.
    #[test]
    fn a_pull_of_small_folders_killed_at_any_step_leaves_each_file_old_or_whole_and_new() {
        killed_at_every_step(
            &SPREAD,
            pull_newer_streamed,
            3 * SPREAD.len(),
            "backup::pull::tests::a_pull_of_small_folders_killed_at_any_step_leaves_each_file_old_or_whole_and_new",
        );
    }

    /// A [`FakePhone`] that says on `pulled` each time a pull has ended.
    struct Telling {
        phone: FakePhone,
        pulled: std::sync::mpsc::Sender<()>,
    }

    impl Device for Telling {
        fn serial(&self) -> &str {
            self.phone.serial()
        }
        fn id(&self) -> String {
            self.phone.id()
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            self.phone.shell(line)
        }
        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            self.phone.shell_to_end(line)
        }
        fn pull(&self, remotes: &[&str], to: &Path) {
            self.phone.pull(remotes, to);
            let _ = self.pulled.send(());
        }
        fn push(&self, locals: &[PathBuf], to: &str) -> Result<(), String> {
            self.phone.push(locals, to)
        }
        fn install(&self, apks: &[PathBuf]) -> Result<(), String> {
            self.phone.install(apks)
        }
        fn connected(&self) -> bool {
            self.phone.connected()
        }
        fn interrupted(&self) -> Option<JobError> {
            self.phone.interrupted()
        }
    }

    /// [`FEW`] files in each of three folders, so three pulls, and the jobs for them in `root`.
    fn three_folders(root: &Path) -> (FakePhone, Vec<Job>) {
        let paths: Vec<String> = ["A/a", "B/b", "C/c"]
            .iter()
            .flat_map(|first| {
                (0..FEW).map(move |i| match i {
                    0 => format!("{first}.jpg"),
                    i => format!("{first}{i}.jpg"),
                })
            })
            .collect();
        let remotes: Vec<String> = paths.iter().map(|p| format!("/sdcard/{p}")).collect();
        let files: Vec<(&str, &str)> = remotes.iter().map(|r| (r.as_str(), "x")).collect();
        let jobs = paths
            .iter()
            .zip(&remotes)
            .map(|(path, remote)| job(root, remote, &format!("files/{path}"), 1))
            .collect();
        (FakePhone::new(&files), jobs)
    }

    /// The first folder's file waits, as it takes its place, for the second folder's pull to
    /// end: only a pull made beside it can, so the test would hang without one.
    #[test]
    fn the_next_batch_comes_from_the_phone_while_this_one_takes_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (phone, jobs) = three_folders(root);
        let (pulled, ended) = std::sync::mpsc::channel();
        let phone = Telling { phone, pulled };
        let waited = std::cell::Cell::new(false);
        let keep = |p: &Path, _: Keep| {
            if p.ends_with("a.jpg") {
                let wait = std::time::Duration::from_secs(60);
                // The first folder's own pull, then the second's.
                waited.set(ended.recv_timeout(wait).is_ok() && ended.recv_timeout(wait).is_ok());
            }
            true
        };

        let got = pull(&phone, jobs, root, None, &|_| {}, &keep, &quiet, &|_| {});

        assert!(waited.get());
        assert_eq!(got.arrived.len(), 3 * FEW, "{:?}", got.errors);
        assert!(!pulling(root).exists() && !pulling_next(root).exists());
    }

    /// Progress names each folder before its pull ends, even one that comes while the folder
    /// before it takes its place: the window shows what is coming from the phone.
    #[test]
    fn progress_names_each_folder_before_it_comes_from_the_phone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (phone, jobs) = three_folders(root);
        let (pulled, ended) = std::sync::mpsc::channel();
        let phone = Telling { phone, pulled };
        // Pulls ended when each folder was named.
        let named = RefCell::new(Vec::new());
        let ends = std::cell::Cell::new(0);
        let report = |msg: Msg| {
            if let Msg::Progress { now, .. } = msg
                && !now.is_empty()
            {
                ends.set(ends.get() + ended.try_iter().count());
                named.borrow_mut().push((now, ends.get()));
            }
        };

        let got = pull(
            &phone,
            jobs,
            root,
            None,
            &|_| {},
            &|_, _| true,
            &report,
            &|_| {},
        );

        assert_eq!(got.arrived.len(), 3 * FEW, "{:?}", got.errors);
        let named = named.into_inner();
        let folders: Vec<&str> = named.iter().map(|(now, _)| now.as_str()).collect();
        assert_eq!(folders, ["files/A", "files/B", "files/C"]);
        for (k, (now, ends)) in named.iter().enumerate() {
            assert!(*ends <= k, "{now} was named after {ends} pulls ended");
        }
    }

    /// Stop while a folder's files take their place: they are kept, the next folder, which may
    /// already be coming, is not, and no pull starts after it.
    #[test]
    fn a_stop_while_a_batch_takes_its_place_keeps_nothing_of_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (phone, jobs) = three_folders(root);
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        let keep = |p: &Path, _: Keep| {
            if p.ends_with("a.jpg") {
                cancel.stop();
            }
            true
        };

        let got = pull(&phone, jobs, root, None, &|_| {}, &keep, &quiet, &|_| {});

        assert_eq!(got.stop, Some(JobError::Stopped));
        assert_eq!(got.arrived.len(), FEW);
        assert!(root.join("files/A/a.jpg").exists());
        assert!(!root.join("files/B/b.jpg").exists());
        assert!(phone.pulls.load(Ordering::Relaxed) <= 2);
        assert!(!pulling(root).exists() && !pulling_next(root).exists());
    }

    /// A junction swapped in for the batch's folder while the batch takes its place: each later
    /// file looks at the folders on its way again, so none is written through it.
    #[test]
    fn a_junction_swapped_in_mid_batch_refuses_the_later_files() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = dir.path();
        let names = ["a.jpg", "b.jpg", "c.jpg"];
        let phone = FakePhone::new(&[
            ("/sdcard/D/a.jpg", "x"),
            ("/sdcard/D/b.jpg", "x"),
            ("/sdcard/D/c.jpg", "x"),
        ]);
        let jobs = names
            .iter()
            .map(|n| job(root, &format!("/sdcard/D/{n}"), &format!("files/D/{n}"), 1))
            .collect();
        fs::create_dir_all(root.join("files/D")).unwrap();
        let swapped = std::cell::Cell::new(false);
        let keep = |p: &Path, _: Keep| {
            if p.ends_with("b.jpg") && !swapped.replace(true) {
                let folder = root.join("files").join("D");
                fs::rename(&folder, root.join("files").join("D-moved")).unwrap();
                crate::disk::link_folder(outside.path(), &folder);
            }
            true
        };

        let got = pull(&phone, jobs, root, None, &|_| {}, &keep, &quiet, &|_| {});

        assert!(!outside.path().join("c.jpg").exists());
        assert!(
            got.errors
                .iter()
                .any(|e| e.contains("c.jpg") && e.contains(crate::a_link!())),
            "{:?}",
            got.errors
        );
    }

    #[test]
    fn a_renamed_file_is_pulled_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let phone = FakePhone::new(&[("/sdcard/D/a.jpg", "a"), ("/sdcard/D/b:c.txt", "b")]);
        let jobs = vec![
            job(root, "/sdcard/D/a.jpg", "files/D/a.jpg", 1),
            job(root, "/sdcard/D/b:c.txt", "files/D/b_c.txt", 1),
        ];
        pull_all(&phone, jobs, root);
        assert_eq!(
            *phone.asked.lock().unwrap(),
            [vec!["/sdcard/D/a.jpg"], vec!["/sdcard/D/b:c.txt"]]
        );
    }

    #[test]
    fn stop_mid_pull_keeps_the_old_copy_and_adds_no_half_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files/D")).unwrap();
        fs::write(root.join("files/D/old.jpg"), "old").unwrap();
        let mut phone = FakePhone::new(&[
            ("/sdcard/A/first.jpg", "11"),
            ("/sdcard/D/new.jpg", "new bytes"),
            ("/sdcard/D/old.jpg", "changed"),
        ]);
        phone.pulls_before_stop = 1;
        let jobs = vec![
            job(root, "/sdcard/A/first.jpg", "files/A/first.jpg", 2),
            job(root, "/sdcard/D/new.jpg", "files/D/new.jpg", 9),
            job(root, "/sdcard/D/old.jpg", "files/D/old.jpg", 7),
        ];
        let kept = RefCell::new(Vec::new());
        let keep = |p: &Path, _: Keep| {
            kept.borrow_mut().push(p.to_path_buf());
            true
        };
        let got = pull(&phone, jobs, root, None, &|_| {}, &keep, &quiet, &|_| {});
        assert_eq!(got.stop, Some(JobError::Stopped));
        assert_eq!(got.arrived.len(), 1);
        assert!(!root.join("files/D/new.jpg").exists());
        assert_eq!(
            fs::read_to_string(root.join("files/D/old.jpg")).unwrap(),
            "old"
        );
        // Nothing went into history: the old copy was never replaced.
        assert!(kept.borrow().iter().all(|p| p.ends_with("first.jpg")));
        assert!(!pulling(root).exists());
    }

    #[test]
    fn an_unplug_ends_the_pull_after_the_batch_that_failed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let names: Vec<String> = (0..5).map(|i| format!("/sdcard/F{i}/x.jpg")).collect();
        let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "xx")).collect();
        let mut phone = FakePhone::new(&files);
        phone.pulls_before_stop = 1;
        phone.why = JobError::Disconnected;
        let jobs = (0..5)
            .map(|i| job(root, &names[i], &format!("files/F{i}/x.jpg"), 2))
            .collect();
        let got = pull_all(&phone, jobs, root);
        assert_eq!(got.stop, Some(JobError::Disconnected));
        assert_eq!(phone.pulls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_batch_is_announced_before_any_of_its_files_take_their_place() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let phone = FakePhone::new(&[("/sdcard/D/a.jpg", "aaa"), ("/sdcard/D/b.jpg", "bb")]);
        let jobs = vec![
            job(root, "/sdcard/D/a.jpg", "files/D/a.jpg", 3),
            job(root, "/sdcard/D/b.jpg", "files/D/b.jpg", 2),
        ];
        let heard = RefCell::new(Vec::new());
        let ahead = |js: &[&Job]| {
            heard
                .borrow_mut()
                .extend(js.iter().map(|j| (j.remote.clone(), j.local.exists())))
        };

        let got = pull(
            &phone,
            jobs,
            root,
            None,
            &ahead,
            &|_, _| true,
            &quiet,
            &|_| {},
        );

        assert_eq!(got.arrived.len(), 2);
        assert_eq!(
            heard.into_inner(),
            [
                ("/sdcard/D/a.jpg".to_string(), false),
                ("/sdcard/D/b.jpg".to_string(), false)
            ]
        );
    }

    #[test]
    fn progress_counts_only_files_that_arrived() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // The phone lists b.jpg with 5 bytes, but only 2 come.
        let phone = FakePhone::new(&[("/sdcard/D/a.jpg", "aaa"), ("/sdcard/D/b.jpg", "bb")]);
        let jobs = vec![
            job(root, "/sdcard/D/a.jpg", "files/D/a.jpg", 3),
            job(root, "/sdcard/D/b.jpg", "files/D/b.jpg", 5),
        ];
        let heard = RefCell::new(Vec::new());
        let each = |js: &[Arrived]| {
            heard
                .borrow_mut()
                .extend(js.iter().map(|(j, _)| j.remote.clone()))
        };
        let got = pull(
            &phone,
            jobs,
            root,
            None,
            &|_| {},
            &|_, _| true,
            &quiet,
            &each,
        );
        assert_eq!(*heard.borrow(), ["/sdcard/D/a.jpg"]);
        assert_eq!(got.errors.len(), 1);
        assert!(
            got.errors[0].contains("arrived with 2 of 5 bytes"),
            "{:?}",
            got.errors
        );
        assert!(!root.join("files/D/b.jpg").exists());
    }

    #[test]
    fn a_new_copy_waits_when_the_old_one_cannot_be_kept() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(root.join("files/a.txt"), "old").unwrap();
        let phone = FakePhone::new(&[("/sdcard/a.txt", "new")]);
        let jobs = vec![job(root, "/sdcard/a.txt", "files/a.txt", 3)];
        let got = pull(
            &phone,
            jobs,
            root,
            None,
            &|_| {},
            &|_, _| false,
            &quiet,
            &|_| {},
        );
        assert!(got.arrived.is_empty());
        assert_eq!(fs::read_to_string(root.join("files/a.txt")).unwrap(), "old");
    }

    #[test]
    fn a_sealed_file_is_sealed_with_the_phones_time() {
        let dir = tempfile::tempdir().unwrap();
        in_a_backup_with_a_password(dir.path());
        let root = dir.path();
        let key = crypt::Key::random();
        let phone = FakePhone::new(&[("/sdcard/a.txt", "secret")]);
        let jobs = vec![job(root, "/sdcard/a.txt", "files/a.txt.pbenc", 6)];
        let got = pull(
            &phone,
            jobs,
            root,
            Some(&key),
            &|_| {},
            &|_, _| true,
            &quiet,
            &|_| {},
        );
        assert_eq!(got.arrived.len(), 1, "{:?}", got.errors);
        let at = root.join("files/a.txt.pbenc");
        let sealed = fs::read(&at).unwrap();
        assert_eq!(
            crate::store::open_bytes(&key, &at, &sealed)
                .unwrap()
                .as_slice(),
            b"secret"
        );
        let meta = fs::metadata(root.join("files/a.txt.pbenc")).unwrap();
        assert_eq!(crate::backup::local::stamp(&meta).1, 1_700_000_000);
        assert_eq!(fs::read_dir(root.join("files")).unwrap().count(), 1);
    }

    #[test]
    fn a_new_sealed_copy_moves_the_plain_one_aside() {
        let dir = tempfile::tempdir().unwrap();
        in_a_backup_with_a_password(dir.path());
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(root.join("files/a.txt"), "old plain").unwrap();
        let key = crypt::Key::random();
        let phone = FakePhone::new(&[("/sdcard/a.txt", "secret")]);
        let jobs = vec![job(root, "/sdcard/a.txt", "files/a.txt.pbenc", 6)];
        let kept = RefCell::new(Vec::new());
        let keep = |p: &Path, _: Keep| {
            kept.borrow_mut().push(p.to_path_buf());
            let _ = fs::remove_file(p);
            true
        };
        let got = pull(
            &phone,
            jobs,
            root,
            Some(&key),
            &|_| {},
            &keep,
            &quiet,
            &|_| {},
        );
        assert_eq!(got.arrived.len(), 1, "{:?}", got.errors);
        assert!(kept.borrow().contains(&root.join("files/a.txt")));
        let names: Vec<_> = fs::read_dir(root.join("files"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["a.txt.pbenc"]);
    }

    #[test]
    fn a_sealed_copy_that_cannot_take_its_place_puts_the_plain_one_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(root.join("files/a.txt"), "old plain").unwrap();
        // A folder where the sealed copy goes, so it cannot be renamed into place.
        fs::create_dir_all(root.join("files/a.txt.pbenc")).unwrap();
        let aside = root.join("aside");
        let key = crypt::Key::random();
        let phone = FakePhone::new(&[("/sdcard/a.txt", "secret")]);
        let jobs = vec![job(root, "/sdcard/a.txt", "files/a.txt.pbenc", 6)];
        let keep = |p: &Path, how: Keep| match how {
            Keep::Replaced => true,
            Keep::Removed => fs::rename(p, &aside).is_ok(),
            Keep::PutBack => !aside.exists() || fs::rename(&aside, p).is_ok(),
        };

        let got = pull(
            &phone,
            jobs,
            root,
            Some(&key),
            &|_| {},
            &keep,
            &quiet,
            &|_| {},
        );

        assert!(got.arrived.is_empty());
        assert_eq!(got.errors.len(), 1, "{:?}", got.errors);
        assert_eq!(
            fs::read_to_string(root.join("files/a.txt")).unwrap(),
            "old plain"
        );
    }

    #[test]
    fn a_sealed_copy_that_cannot_take_its_place_gives_back_every_copy_it_moved() {
        let dir = tempfile::tempdir().unwrap();
        in_a_backup_with_a_password(dir.path());
        let root = dir.path();
        let pulled = root.join("pulled");
        fs::write(&pulled, "new").unwrap();
        let key = crypt::Key::random();
        let job = job(root, "/sdcard/a.txt", "files/a.txt.pbenc", 3);
        // A folder where the sealed copy goes, so it cannot be renamed into place.
        fs::create_dir_all(job.local.join("in the way")).unwrap();
        let plain = root.join("files/a.txt");
        let asked = RefCell::new(Vec::new());
        let keep = |p: &Path, how: Keep| {
            asked.borrow_mut().push((p.to_path_buf(), how));
            true
        };

        assert!(take_place(&pulled, &job, Some(&key), &keep).is_err());

        let asked = asked.borrow();
        assert_eq!(
            asked[..2],
            [
                (job.local.clone(), Keep::Replaced),
                (plain.clone(), Keep::Removed)
            ]
        );
        assert!(
            asked.contains(&(job.local.clone(), Keep::PutBack)),
            "{asked:?}"
        );
        assert!(asked.contains(&(plain, Keep::PutBack)), "{asked:?}");
    }

    #[test]
    fn a_plain_copy_that_cannot_move_aside_gives_the_sealed_one_back() {
        let dir = tempfile::tempdir().unwrap();
        in_a_backup_with_a_password(dir.path());
        let root = dir.path();
        let pulled = root.join("pulled");
        fs::write(&pulled, "new").unwrap();
        let key = crypt::Key::random();
        let job = job(root, "/sdcard/a.txt", "files/a.txt.pbenc", 3);
        let asked = RefCell::new(Vec::new());
        let keep = |p: &Path, how: Keep| {
            asked.borrow_mut().push((p.to_path_buf(), how));
            how != Keep::Removed
        };

        assert!(take_place(&pulled, &job, Some(&key), &keep).is_err());

        assert!(
            asked.borrow().contains(&(job.local.clone(), Keep::PutBack)),
            "{:?}",
            asked.borrow()
        );
        assert!(!job.local.exists());
    }

    #[test]
    fn a_file_that_changed_on_the_phone_while_copying_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut phone = FakePhone::new(&[("/sdcard/D/a.db", "aaaa"), ("/sdcard/D/b.jpg", "bb")]);
        phone.times.insert("/sdcard/D/a.db".into(), TIME + 60);
        let jobs = vec![
            job(root, "/sdcard/D/a.db", "files/D/a.db", 4),
            job(root, "/sdcard/D/b.jpg", "files/D/b.jpg", 2),
        ];

        let got = pull_all(&phone, jobs, root);

        assert!(!root.join("files/D/a.db").exists());
        assert_eq!(got.errors.len(), 1);
        assert!(got.errors[0].contains(CHANGED), "{:?}", got.errors);
        assert_eq!(got.arrived.len(), 1);
    }

    #[test]
    fn an_unchanged_file_is_kept_after_the_second_look() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let phone = FakePhone::new(&[("/sdcard/D/a.db", "aaaa")]);
        let jobs = vec![job(root, "/sdcard/D/a.db", "files/D/a.db", 4)];

        let got = pull_all(&phone, jobs, root);

        assert!(got.errors.is_empty(), "{:?}", got.errors);
        assert_eq!(
            fs::read_to_string(root.join("files/D/a.db")).unwrap(),
            "aaaa"
        );
    }

    #[test]
    fn a_file_the_phone_did_not_say_is_unchanged_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let phone = FakePhone::new(&[("/sdcard/a.txt", "abc")]);
        let mut now = second_look(&phone, &[]);
        now.unanswered.insert("/sdcard/a.txt".into());

        let said = now.unchanged(&job(root, "/sdcard/a.txt", "files/a.txt", 3));

        assert_eq!(said, Err(UNCHECKED.to_string()));
    }

    #[test]
    fn a_staging_folder_that_still_holds_old_files_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // A leftover in place of the staging folder that cannot be removed as a folder.
        fs::write(pulling(root), "old").unwrap();
        let phone = FakePhone::new(&[("/sdcard/a.txt", "new")]);
        let jobs = vec![job(root, "/sdcard/a.txt", "files/a.txt", 3)];

        let got = pull_all(&phone, jobs, root);

        assert!(got.arrived.is_empty());
        assert_eq!(phone.pulls.load(Ordering::Relaxed), 0);
        assert!(
            got.errors[0].contains("could not be used"),
            "{:?}",
            got.errors
        );
        assert!(!root.join("files/a.txt").exists());
    }

    #[test]
    fn a_fresh_staging_folder_must_be_empty() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().join("stage");
        fs::create_dir_all(tmp.join("batch")).unwrap();
        fs::write(tmp.join("batch/a.jpg"), "old").unwrap();

        fresh_stage(&tmp).unwrap();

        assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0);
    }

    /// Windows only: Linux lets a file be moved or removed while another program has it open,
    /// so nothing is held there.
    #[cfg(windows)]
    #[test]
    fn a_staging_file_held_open_fails_the_batch_instead_of_being_reused() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let left = pulling(root).join("one-0");
        fs::create_dir_all(left.parent().unwrap()).unwrap();
        fs::write(&left, "old").unwrap();
        let _held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&left)
            .unwrap();
        let phone = FakePhone::new(&[("/sdcard/a:b.txt", "new")]);
        let jobs = vec![job(root, "/sdcard/a:b.txt", "files/a_b.txt", 3)];

        let got = pull_all(&phone, jobs, root);

        assert!(got.arrived.is_empty());
        assert_eq!(phone.pulls.load(Ordering::Relaxed), 0);
        assert!(!root.join("files/a_b.txt").exists());
    }

    #[test]
    fn an_app_whose_new_piece_fails_keeps_all_its_old_pieces() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("apps/com.x")).unwrap();
        fs::write(root.join("apps/com.x/base.apk"), "old base").unwrap();
        fs::write(root.join("apps/com.x/split.apk"), "old split").unwrap();
        // The phone lists base.apk with 9 bytes, but only 8 come.
        let phone = FakePhone::new(&[
            ("/data/app/com.x/base.apk", "new base"),
            ("/data/app/com.x/split.apk", "new split!"),
        ]);
        let jobs = vec![
            job(root, "/data/app/com.x/base.apk", "apps/com.x/base.apk", 9),
            job(
                root,
                "/data/app/com.x/split.apk",
                "apps/com.x/split.apk",
                10,
            ),
        ];

        let got = pull_all(&phone, jobs, root);

        assert!(got.arrived.is_empty());
        assert_eq!(got.errors.len(), 2);
        let read = |p: &str| fs::read_to_string(root.join(p)).unwrap();
        assert_eq!(read("apps/com.x/base.apk"), "old base");
        assert_eq!(read("apps/com.x/split.apk"), "old split");
    }

    #[test]
    fn a_copy_that_cannot_take_its_place_gives_the_older_copy_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let pulled = root.join("pulled");
        fs::write(&pulled, "new").unwrap();
        // A folder where the file goes: the move cannot happen.
        let job = job(root, "/sdcard/a.jpg", "files/a.jpg", 3);
        fs::create_dir_all(job.local.join("in the way")).unwrap();
        let asked = std::cell::RefCell::new(Vec::new());
        let keep = |_: &Path, how: Keep| {
            asked.borrow_mut().push(how);
            true
        };

        assert!(take_place(&pulled, &job, None, &keep).is_err());
        assert_eq!(*asked.borrow(), [Keep::Replaced, Keep::PutBack]);
        assert!(!pulled.exists());
    }

    #[test]
    fn an_app_whose_piece_cannot_take_its_place_gets_its_old_pieces_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let aside = root.join("aside");
        fs::create_dir_all(root.join("apps/com.x")).unwrap();
        fs::create_dir_all(&aside).unwrap();
        fs::write(root.join("apps/com.x/base.apk"), "old base").unwrap();
        fs::write(root.join("apps/com.x/split.apk"), "old split").unwrap();
        let phone = FakePhone::new(&[
            ("/data/app/com.x/base.apk", "new base"),
            ("/data/app/com.x/extra.apk", "new extra"),
            ("/data/app/com.x/split.apk", "new split"),
        ]);
        let jobs = vec![
            job(root, "/data/app/com.x/base.apk", "apps/com.x/base.apk", 8),
            job(root, "/data/app/com.x/extra.apk", "apps/com.x/extra.apk", 9),
            job(root, "/data/app/com.x/split.apk", "apps/com.x/split.apk", 9),
        ];
        // History here is the folder `aside`; split.apk's older copy cannot be kept.
        let keep = |p: &Path, how: Keep| {
            let kept = aside.join(p.file_name().unwrap());
            match how {
                Keep::Replaced => {
                    !p.ends_with("split.apk") && (!p.exists() || fs::copy(p, &kept).is_ok())
                }
                Keep::Removed => true,
                Keep::PutBack => !kept.exists() || fs::rename(&kept, p).is_ok(),
            }
        };

        let got = pull(&phone, jobs, root, None, &|_| {}, &keep, &quiet, &|_| {});

        assert!(got.arrived.is_empty());
        assert_eq!(got.errors.len(), 3, "{:?}", got.errors);
        let read = |p: &str| fs::read_to_string(root.join(p)).unwrap();
        assert_eq!(read("apps/com.x/base.apk"), "old base");
        assert_eq!(read("apps/com.x/split.apk"), "old split");
        assert!(!root.join("apps/com.x/extra.apk").exists());
    }

    #[test]
    fn a_renamed_app_piece_goes_with_the_other_pieces() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let phone = FakePhone::new(&[
            ("/data/app/com.x/base.apk", "base"),
            ("/data/app/com.x/BASE.apk", "other"),
        ]);
        let jobs = vec![
            job(root, "/data/app/com.x/base.apk", "apps/com.x/base.apk", 4),
            job(
                root,
                "/data/app/com.x/BASE.apk",
                "apps/com.x/BASE (2).apk",
                5,
            ),
        ];

        let got = pull_all(&phone, jobs, root);

        assert_eq!(got.arrived.len(), 2, "{:?}", got.errors);
        assert_eq!(
            fs::read_to_string(root.join("apps/com.x/BASE (2).apk")).unwrap(),
            "other"
        );
    }

    /// The pull a backup makes, through the adb server's own protocol: on a phone with shell
    /// protocol v2 and on an old one without it, as Android 6 is. No adb.exe is started.
    #[test]
    fn a_pull_through_the_adb_server_places_every_file_on_new_and_old_phones() {
        use crate::phone::AdbDevice;
        use crate::phone::link::{Link, tests::exe_for};
        use crate::phone::wire::fake::{FakeServer, SERIAL};
        for v2 in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let fake = FakeServer::start(
                &[
                    ("/sdcard/D/a.jpg", b"aaaa"),
                    ("/sdcard/D/b.jpg", b"bb"),
                    ("/sdcard/E/c.jpg", b"c"),
                ],
                v2,
            );
            let phone = AdbDevice::through(SERIAL, Link::faked(fake.server(), exe_for(&fake)));
            let jobs = vec![
                job(root, "/sdcard/D/a.jpg", "D/a.jpg", 4),
                job(root, "/sdcard/D/b.jpg", "D/b.jpg", 2),
                job(root, "/sdcard/E/c.jpg", "E/c.jpg", 1),
            ];

            let got = pull(
                &phone,
                jobs,
                root,
                None,
                &|_| {},
                &|_, _| true,
                &quiet,
                &|_| {},
            );

            assert!(got.errors.is_empty(), "{:?}", got.errors);
            assert_eq!(got.arrived.len(), 3);
            for (at, bytes) in [
                ("D/a.jpg", &b"aaaa"[..]),
                ("D/b.jpg", b"bb"),
                ("E/c.jpg", b"c"),
            ] {
                assert_eq!(fs::read(root.join(at)).unwrap(), bytes);
            }
            assert_eq!(phone.link().took_over(), 0);
            assert_eq!(crate::phone::adb_started(SERIAL), 0);
        }
    }

    /// A thousand small files of one folder pulled through the adb server from a phone whose
    /// `tar` does as `tar` says, giving the fake server for its counts. Asserts that every file
    /// arrived whole with the SHA-256 of its bytes, that no adb.exe was
    /// started, that each copy was opened once (written and flushed through the same handle)
    /// and that each sum is its bytes', so none is read again to be hashed.
    fn a_thousand_through_the_adb_server(
        tar: crate::phone::wire::fake::Tar,
    ) -> crate::phone::wire::fake::FakeServer {
        use crate::phone::AdbDevice;
        use crate::phone::link::{Link, tests::exe_for};
        use crate::phone::wire::fake::{FakeServer, SERIAL};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let files: Vec<(String, Vec<u8>)> = (0..1000)
            .map(|i| {
                (
                    format!("/sdcard/DCIM/{i}.jpg"),
                    format!("photo {i}").into_bytes(),
                )
            })
            .collect();
        let on_phone: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(p, b)| (p.as_str(), b.as_slice()))
            .collect();
        let fake = FakeServer::start(&on_phone, true);
        fake.tar_is(tar);
        let phone = AdbDevice::through(SERIAL, Link::faked(fake.server(), exe_for(&fake)));
        let jobs = files
            .iter()
            .enumerate()
            .map(|(i, (p, b))| job(root, p, &format!("DCIM/{i}.jpg"), b.len()))
            .collect();
        let sums = RefCell::new(Vec::new());

        let got = pull(
            &phone,
            jobs,
            root,
            None,
            &|_| {},
            &|_, _| true,
            &quiet,
            &|arrived| sums.borrow_mut().extend(arrived.iter().cloned()),
        );

        assert!(got.errors.is_empty(), "{:?}", &got.errors[..3]);
        assert_eq!(got.arrived.len(), 1000);
        assert_eq!(crate::phone::adb_started(SERIAL), 0);
        assert_eq!(phone.link().took_over(), 0);
        assert_eq!(crate::disk::opened_under(root), 1000);
        let sums = sums.into_inner();
        assert_eq!(sums.len(), 1000);
        for (job, sum) in sums {
            assert_eq!(sum, Some(crate::backup::sha256(&job.local).unwrap()));
        }
        fake
    }

    /// Counting test, on a phone with no `tar`: a thousand files pulled through the adb server
    /// start no adb.exe at all and are each opened once, on one sync connection.
    #[test]
    fn a_thousand_files_through_the_adb_server_start_no_adb_exe_and_open_each_once() {
        let fake = a_thousand_through_the_adb_server(crate::phone::wire::fake::Tar::Missing);

        // One sync connection for the whole job, though the files came in five batches.
        assert_eq!(fake.syncs.load(Ordering::Relaxed), 1);
        assert_eq!(fake.recvs.load(Ordering::Relaxed), 1000);
    }

    /// Counting test, on a phone whose `tar` passed its test: a thousand small files come in
    /// one `tar` stream for each batch of the pull, not one request each, and still each is
    /// opened once and hashed as it is written.
    #[test]
    fn a_thousand_small_files_come_in_one_stream_a_batch() {
        let fake = a_thousand_through_the_adb_server(crate::phone::wire::fake::Tar::Good);

        let lines = fake.lines.lock().unwrap();
        let streams = lines.iter().filter(|l| l.starts_with("tar -cf -")).count();
        // The test of the phone's tar, then one stream for each batch of 200.
        assert_eq!(streams, 1000 / BATCH);
        assert_eq!(
            lines.iter().filter(|l| l.contains("pb-tar-probe")).count(),
            1
        );
        assert_eq!(fake.recvs.load(Ordering::Relaxed), 0);
        assert_eq!(fake.syncs.load(Ordering::Relaxed), 0);
        // Every request: the test, the streams, and one line a batch asking each file's size
        // and time again (shell_each's lines of at most 100 paths): no longer one a file.
        let asked_again = lines.iter().filter(|l| l.starts_with("stat ")).count();
        assert_eq!(asked_again, 10);
        assert_eq!(lines.len(), 1 + streams + asked_again);
    }

    /// Counting test: five hundred folders of two small files, a name the same in each, share their
    /// pulls, where each folder cost the phone a program of its own. Each file arrives whole in its
    /// own folder, on a phone with a `tar` to trust and on an older one, which copies them one by
    /// one on one connection.
    #[test]
    fn many_small_folders_share_their_pulls() {
        use crate::phone::AdbDevice;
        use crate::phone::link::{Link, tests::exe_for};
        use crate::phone::wire::fake::{FakeServer, SERIAL, Tar};
        const FOLDERS: usize = 500;
        for (tar, copied_alone) in [(Tar::Good, 0), (Tar::Old, 2 * FOLDERS)] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let files: Vec<(String, Vec<u8>)> = (0..FOLDERS)
                .flat_map(|i| {
                    ["cover.jpg", "song.mp3"].map(|name| {
                        let bytes = format!("{name} of {i}").into_bytes();
                        (format!("/sdcard/Music/{i}/{name}"), bytes)
                    })
                })
                .collect();
            let on_phone: Vec<(&str, &[u8])> = files
                .iter()
                .map(|(p, b)| (p.as_str(), b.as_slice()))
                .collect();
            let fake = FakeServer::start(&on_phone, true);
            fake.tar_is(tar);
            let phone = AdbDevice::through(SERIAL, Link::faked(fake.server(), exe_for(&fake)));
            let local = |remote: &str| remote.replacen("/sdcard", "files", 1);
            let jobs = files
                .iter()
                .map(|(p, b)| job(root, p, &local(p), b.len()))
                .collect();

            let got = pull(
                &phone,
                jobs,
                root,
                None,
                &|_| {},
                &|_, _| true,
                &quiet,
                &|_| {},
            );

            assert!(got.errors.is_empty(), "{tar:?}: {:?}", &got.errors[..3]);
            for (remote, bytes) in &files {
                assert_eq!(&fs::read(root.join(local(remote))).unwrap(), bytes);
            }
            assert_eq!(phone.link().took_over(), 0);
            assert_eq!(fake.recvs.load(Ordering::Relaxed), copied_alone, "{tar:?}");
            assert!(fake.syncs.load(Ordering::Relaxed) <= 1, "{tar:?}");
            let lines = fake.lines.lock().unwrap().len();
            assert!(lines <= FOLDERS / 10, "{tar:?}: {lines} programs");
        }
    }

    #[test]
    fn small_folders_and_renamed_files_go_together_under_the_folder_they_share() {
        let root = Path::new("backup");
        let mut jobs: Vec<Job> = (0..FEW)
            .map(|i| {
                job(
                    root,
                    &format!("/sdcard/DCIM/{i:02}"),
                    &format!("files/DCIM/{i:02}"),
                    1,
                )
            })
            .collect();
        jobs.insert(0, job(root, "/sdcard/P/A/a", "files/P/A/a", 1));
        jobs.insert(9, job(root, "/sdcard/P/B/b", "files/P/B/b", 1));
        jobs.push(job(root, "/sdcard/P/c:c", "files/P/c_c", 1));

        let units = group(jobs, root);

        let got: Vec<(usize, PathBuf)> = units
            .iter()
            .map(|u| (u.jobs.len(), PathBuf::from(&u.now)))
            .collect();
        assert_eq!(
            got,
            [
                (FEW, Path::new("files").join("DCIM")),
                (3, Path::new("files").join("P"))
            ]
        );
    }

    /// However the adb server fails mid-copy, with no adb.exe to take over, no file takes its
    /// place with wrong or missing bytes: each is a clear error of its own and the older copy
    /// stays.
    #[test]
    fn a_copy_the_adb_server_spoils_never_takes_its_place() {
        use crate::phone::AdbDevice;
        use crate::phone::link::Link;
        use crate::phone::wire::fake::{FakeServer, Fault, SERIAL};
        let data: Vec<u8> = (0..150_000u32).map(|i| (i % 249) as u8).collect();
        for fault in [
            Fault::CutMidFile,
            Fault::LongChunk,
            Fault::SyncFail,
            Fault::Short,
            Fault::Nonsense,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            fs::create_dir_all(root.join("D")).unwrap();
            fs::write(root.join("D/a.bin"), "old").unwrap();
            let fake = FakeServer::start(
                &[("/sdcard/D/a.bin", &data), ("/sdcard/D/b.bin", &data)],
                true,
            );
            fake.fail_with(fault);
            let no_adb_exe = std::sync::Arc::new(|_: &[String]| Vec::new());
            let phone = AdbDevice::through(SERIAL, Link::faked(fake.server(), no_adb_exe));
            let jobs = vec![
                job(root, "/sdcard/D/a.bin", "D/a.bin", data.len()),
                job(root, "/sdcard/D/b.bin", "D/b.bin", data.len()),
            ];

            let got = pull(
                &phone,
                jobs,
                root,
                None,
                &|_| {},
                &|_, _| true,
                &quiet,
                &|_| {},
            );

            assert!(got.arrived.is_empty(), "{fault:?}");
            assert_eq!(got.errors.len(), 2, "{fault:?}: {:?}", got.errors);
            assert_eq!(fs::read(root.join("D/a.bin")).unwrap(), b"old", "{fault:?}");
            assert!(!root.join("D/b.bin").exists(), "{fault:?}");
        }
    }
    /// However a phone's `tar` stream goes wrong, with no adb.exe to take over and each file's
    /// own copy failing too, no file takes its place with wrong or missing bytes: each is its
    /// whole new copy, or a clear error with the older copy kept.
    #[test]
    fn a_stream_that_goes_wrong_never_puts_a_wrong_file_in_place() {
        use crate::phone::AdbDevice;
        use crate::phone::link::Link;
        use crate::phone::wire::fake::{FakeServer, Fault, SERIAL, Tar};
        let new: Vec<Vec<u8>> = (0..5u8)
            .map(|i| vec![i + 1; 1000 + usize::from(i)])
            .collect();
        for tar in [
            Tar::Vanished,
            Tar::CutMidFile,
            Tar::NoEnd,
            Tar::Extra,
            Tar::Drop,
            Tar::Renamed,
            Tar::WrongSize,
            Tar::WrongTime,
            Tar::Escape,
            Tar::Garbage,
            Tar::Twice,
            Tar::Link,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            fs::create_dir_all(root.join("D")).unwrap();
            let remotes: Vec<String> = (0..5).map(|i| format!("/sdcard/D/{i}.bin")).collect();
            for i in 0..5 {
                fs::write(root.join(format!("D/{i}.bin")), "old").unwrap();
            }
            let on_phone: Vec<(&str, &[u8])> = remotes
                .iter()
                .zip(&new)
                .map(|(r, b)| (r.as_str(), b.as_slice()))
                .collect();
            let fake = FakeServer::start(&on_phone, true);
            fake.tar_is(tar);
            fake.fail_with(Fault::SyncFail);
            let no_adb_exe = std::sync::Arc::new(|_: &[String]| Vec::new());
            let phone = AdbDevice::through(SERIAL, Link::faked(fake.server(), no_adb_exe));
            let jobs = (0..5)
                .map(|i| job(root, &remotes[i], &format!("D/{i}.bin"), new[i].len()))
                .collect();

            let got = pull(
                &phone,
                jobs,
                root,
                None,
                &|_| {},
                &|_, _| true,
                &quiet,
                &|_| {},
            );

            assert_eq!(got.arrived.len() + got.errors.len(), 5, "{tar:?}");
            // Only a stream with no end brings every file whole.
            assert_eq!(got.errors.is_empty(), tar == Tar::NoEnd, "{tar:?}");
            for (i, bytes) in new.iter().enumerate() {
                let now = fs::read(root.join(format!("D/{i}.bin"))).unwrap();
                let arrived = got.arrived.iter().any(|j| j.remote == remotes[i]);
                let want = if arrived { bytes.as_slice() } else { b"old" };
                assert_eq!(now, want, "{tar:?}: {i}");
            }
            assert!(!root.join("extra.jpg").exists() && !dir.path().join("0.bin").exists());
        }
    }
    /// Timing runs: `cargo speed`.
    mod speed {
        use super::*;
        use crate::phone::AdbDevice;
        use crate::phone::link::{Link, tests::exe_for};
        use crate::phone::wire::fake::{FakeServer, SERIAL};
        use std::time::Instant;

        /// What one shell line costs the direct way, against a fake adb server on this
        /// computer (a real phone adds its own time on the cable), and a 20,000-file pull
        /// through it into a backup folder: written, hashed, flushed and placed.
        #[test]
        #[ignore = "timing run"]
        fn shell_lines_and_twenty_thousand_files_through_the_adb_server() {
            let files: Vec<(String, Vec<u8>)> = (0..20_000)
                .map(|i| {
                    (
                        format!("/sdcard/D{}/{i}.jpg", i / 1000),
                        vec![(i % 251) as u8; 4096],
                    )
                })
                .collect();
            let on_phone: Vec<(&str, &[u8])> = files
                .iter()
                .map(|(p, b)| (p.as_str(), b.as_slice()))
                .collect();
            let fake = FakeServer::start(&on_phone, true);
            let lines = AdbDevice::through(SERIAL, Link::faked(fake.server(), exe_for(&fake)));
            let mut took: Vec<f64> = (0..200)
                .map(|_| {
                    let started = Instant::now();
                    lines.shell("echo hi").unwrap();
                    started.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            took.sort_by(f64::total_cmp);
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let phone = AdbDevice::through(SERIAL, Link::faked(fake.server(), exe_for(&fake)));
            let jobs = files
                .iter()
                .enumerate()
                .map(|(i, (p, b))| job(root, p, &format!("D{}/{i}.jpg", i / 1000), b.len()))
                .collect();

            let started = Instant::now();
            let got = pull(
                &phone,
                jobs,
                root,
                None,
                &|_| {},
                &|_, _| true,
                &|_| {},
                &|_| {},
            );
            let pulled = started.elapsed();

            assert_eq!(got.arrived.len(), 20_000);
            assert_eq!(phone.link().took_over(), 0);
            println!(
                "direct: shell line (median of 200) {:.2} ms; 20,000 files pulled and placed in {:.1} s ({:.2} ms a file)",
                took[100],
                pulled.as_secs_f64(),
                pulled.as_secs_f64() * 1000.0 / 20_000.0
            );
        }
    }

    #[test]
    fn a_folders_files_go_in_batches_in_their_order() {
        let root = Path::new("D:\\Backup");
        let job = |name: String| Job {
            remote: format!("/sdcard/DCIM/{name}"),
            size: 1,
            mtime: 1,
            local: root.join("files").join("DCIM").join(&name),
        };
        let mut names: Vec<String> = (0..450).map(|i| format!("{i:04}.jpg")).collect();
        // Long names end a batch early, by the characters its paths take.
        names.extend((0..5).map(|i| format!("{i}{}", "x".repeat(9_000))));
        let jobs: Vec<Job> = names.into_iter().map(job).collect();
        let expected: Vec<Vec<String>> = split(&jobs)
            .iter()
            .map(|b| b.iter().map(|j| j.remote.clone()).collect())
            .collect();

        let units = group(jobs, root);

        let got: Vec<Vec<String>> = units
            .iter()
            .map(|u| u.jobs.iter().map(|j| j.remote.clone()).collect())
            .collect();
        assert_eq!(got, expected);
        assert_eq!(
            got.iter().map(Vec::len).collect::<Vec<_>>(),
            [200, 200, 52, 2, 1]
        );
        let shown = Path::new("files").join("DCIM").display().to_string();
        assert!(units.iter().all(|u| !u.together && u.now == shown));
    }
}
