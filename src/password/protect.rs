//! Turning a backup's password on, changing what it protects, and turning it off, for the
//! files already in the backup. Each file is written whole under its new name, synced, given
//! its old file time, and only then is the old one deleted, so a stop or a crash loses nothing:
//! running it again carries on where it ended.

use crate::backup::{Disk, load_sums, normalize_sums, rel, sha256, write_sums};
use crate::disk::{BackupRel, BackupRoot, delete, remove_stale_staging, stale_staging_note, walk};
use crate::job::{Cancel, JobError, Msg, hold_while, par_map, stopped};
use crate::library::{HISTORY, Recorder, rename_in_runs, runs};
use crate::password::crypt;
use crate::password::lock::{
    Pending, Scope, drop_password, hex, key, lock_of, locked, set_pending,
};
use crate::store::{
    copy_hashed, is_scratch_folder, is_sealed, plain_path, plain_rel, plain_sha256, protects,
};
use crate::words::{changed_since_backup, count, files, were};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The other name of a backup file: `X` for `X.pbenc`, `X.pbenc` for `X`.
fn other_name(rel: &str) -> String {
    match rel.strip_suffix(&format!(".{}", crypt::EXT)) {
        Some(plain) => plain.to_string(),
        None => format!("{rel}.{}", crypt::EXT),
    }
}

/// The other name of a file on disk: `X` for `X.pbenc`, `X.pbenc` for `X`.
fn other_path(path: &Path) -> PathBuf {
    if is_sealed(path) {
        plain_path(path)
    } else {
        crypt::sealed_path(path)
    }
}

/// Every file of the backup that a password can protect: everything in its folders (hidden
/// files and phone files ending in `.part` too), not its own lists at the top, exports, or
/// this app's unfinished copies. Links are never followed. Err when a folder cannot be read:
/// a file missed here would stay sealed after the password is gone.
fn backup_files_all(root: &Path) -> Result<Vec<PathBuf>, String> {
    let found = walk(root, is_scratch_folder);
    if let Some((path, e)) = found.errors.first() {
        return Err(format!("Cannot read {}: {e}", path.display()));
    }
    Ok(found
        .files
        .into_iter()
        .filter(|f| f.rel.contains('/'))
        .map(|f| f.path)
        .collect())
}

/// Deletes a file that was copied. A read-only file is made writable first, as Windows
/// refuses to delete it otherwise.
fn remove_source(path: &Path) -> io::Result<()> {
    match delete(path) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied && cfg!(windows) => {
            let mut perms = fs::metadata(path)?.permissions();
            // Windows only: this clears the read-only mark, it opens nothing to others.
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            fs::set_permissions(path, perms)?;
            delete(path)
        }
        done => done,
    }
}

/// The SHA-256 each file had when it was listed (`checksums.sha256` for the latest files, each
/// run's `run.json` for the copies it kept), by path inside the backup. Err when the
/// checksums cannot be read: a damaged file would then be listed with a fresh sum.
fn listed_sums(root: &Path) -> Result<HashMap<String, String>, String> {
    let mut sums: HashMap<String, String> = load_sums(root)
        .map_err(|e| format!("Cannot read {e}"))?
        .into_iter()
        .map(|(path, sum)| (path.to_string(), sum))
        .collect();
    for run in runs(root) {
        for r in run.replaced {
            if let Some(sum) = r.sum {
                sums.insert(format!("{HISTORY}/{}/{}", run.name, r.path), sum);
            }
        }
    }
    Ok(sums)
}

/// What one conversion did, for the lists and the message.
#[derive(Default)]
struct Converted {
    done: usize,
    total: usize,
    failed: Vec<String>,
    /// Files that no longer matched their checksum before they were converted. They keep the
    /// old sum, so Verify goes on listing them.
    damaged: Vec<String>,
    /// Files just written (or kept when both names were there), with the SHA-256 to list.
    fresh: HashMap<PathBuf, String>,
    /// Older copies moved into a history run because both names held different files.
    moved: usize,
    /// Half-written copies of an earlier run that could not be removed.
    stale: Vec<PathBuf>,
}

/// Seals or opens each file so that exactly the files `scope` covers are sealed (None: none
/// are), then renames them in the checksums and the history. Needs the backup unlocked. Ends
/// early on the job's Stop or when `stop` says so; waits before each file while `paused` says
/// so (the Pause button, for the app).
fn convert(
    root: &Path,
    scope: Option<Scope>,
    report: &dyn Fn(Msg),
    stop: &dyn Fn() -> bool,
    paused: &dyn Fn() -> bool,
) -> Result<Converted, String> {
    let stopped = || stopped() || stop();
    let key = key(root).ok_or(JobError::Locked)?;
    // A copy an earlier run left half written can be of a protected file, open to anyone.
    let mut out = Converted {
        stale: remove_stale_staging(root),
        ..Converted::default()
    };
    let mut sums = load_sums(root).map_err(|e| format!("Cannot read {e}"))?;
    if normalize_sums(root, &Disk::read(root), &mut sums) {
        write_sums(root, &sums).map_err(|e| format!("Cannot write checksums: {e}"))?;
    }
    // An older copy moved into history may itself need converting, so look once more.
    for _ in 0..2 {
        // Read each time: the run that moved a copy into history lists its sum.
        let listed = listed_sums(root)?;
        let todo: Vec<PathBuf> = backup_files_all(root)?
            .into_iter()
            .filter(|f| {
                let want = scope.is_some_and(|s| protects(s, &rel(root, &plain_path(f))));
                is_sealed(f) != want
            })
            .collect();
        out.total += todo.len();
        let moved_before = out.moved;
        // A file whose other name is free is changed on its own, side by side with others. One
        // whose other name is taken, or is also another file's other name, may need the
        // history, so those are changed one at a time after the rest.
        let mut others: HashMap<PathBuf, usize> = HashMap::new();
        for f in &todo {
            *others.entry(other_path(f)).or_default() += 1;
        }
        let (alone, both): (Vec<&PathBuf>, Vec<&PathBuf>) = todo.iter().partition(|f| {
            let other = other_path(f);
            others.get(&other) == Some(&1) && !other.exists()
        });
        let (done, total) = (out.done, out.total);
        let mut shown = usize::MAX;
        let mut progress = |n: usize| {
            if n != shown {
                shown = n;
                report(Msg::Progress {
                    done: done + n,
                    total,
                    now: alone
                        .get(n)
                        .map(|f| rel(root, &plain_path(f)))
                        .unwrap_or_default(),
                });
            }
        };
        let changed = change_side_by_side(root, &key, &alone, &listed, &mut progress, stop, paused);
        count_changed(root, &alone, changed, &mut out);
        let mut history: Option<Recorder> = None;
        for f in both {
            if hold_while(&|| paused() && !stop()) || stop() {
                break;
            }
            report(Msg::Progress {
                done: out.done,
                total: out.total,
                now: rel(root, &plain_path(f)),
            });
            let seal = (!is_sealed(f)).then_some(&key);
            match convert_one(root, f, seal, &listed, &mut history, &mut out) {
                Ok(()) => out.done += 1,
                Err(e) => out.failed.push(format!("{}: {e}", rel(root, f))),
            }
        }
        if let Some(rec) = history {
            out.failed.extend(rec.finish());
        }
        if out.moved == moved_before || stopped() {
            break;
        }
    }
    let damaged = rename_lists(root, scope, &out.fresh)?;
    out.damaged.extend(damaged);
    if stopped() {
        return Err(format!(
            "You stopped it after {} of {}. Nothing is lost; press Finish now on the backup to change the rest.",
            count(out.done),
            files(out.total)
        ));
    }
    if !out.failed.is_empty() {
        return Err(format!(
            "{} could not be changed, for example {}. Nothing is lost; press Finish now on the backup to try them again.",
            files(out.failed.len()),
            out.failed
                .iter()
                .take(3)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    Ok(out)
}

/// Seals or opens each of `files`, whose other names are free, on several threads (see
/// [`par_map`]). Each file is still written whole, synced and renamed before the old one is
/// deleted, so a stop or a crash part way loses nothing. A file not yet begun is left on the
/// job's Stop or when `stop` says so, and waits while `paused` says so: both are asked on this
/// thread, as they need not be safe to ask from another. `progress` is told how many are done.
fn change_side_by_side(
    root: &Path,
    key: &crypt::Key,
    files: &[&PathBuf],
    listed: &HashMap<String, String>,
    progress: &mut dyn FnMut(usize),
    stop: &dyn Fn() -> bool,
    paused: &dyn Fn() -> bool,
) -> Vec<Outcome> {
    let (halt, held) = (AtomicBool::new(stop()), AtomicBool::new(paused()));
    par_map(
        files,
        |f| {
            if hold_while(&|| held.load(Ordering::Relaxed) && !halt.load(Ordering::Relaxed))
                || halt.load(Ordering::Relaxed)
            {
                return None;
            }
            let seal = (!is_sealed(f)).then_some(key);
            Some(copy_over(root, f, seal, listed).map(|c| (c, remove_source(f))))
        },
        &mut |n| {
            halt.store(stop(), Ordering::Relaxed);
            held.store(paused(), Ordering::Relaxed);
            progress(n);
        },
    )
}

/// Adds what [`change_side_by_side`] did with each of `files` to `out`.
fn count_changed(root: &Path, files: &[&PathBuf], changed: Vec<Outcome>, out: &mut Converted) {
    for (f, r) in files.iter().zip(changed) {
        match r {
            None => {}
            Some(Ok((c, removed))) => {
                out.add(c);
                match removed {
                    Ok(()) => out.done += 1,
                    Err(e) => out.failed.push(format!("{}: {e}", rel(root, f))),
                }
            }
            Some(Err(e)) => out.failed.push(format!("{}: {e}", rel(root, f))),
        }
    }
}

/// Seals (`seal`) or opens one file under its other name, then deletes it. When the other name
/// is already taken (a stopped change, then a backup), neither copy is overwritten.
fn convert_one(
    root: &Path,
    f: &Path,
    seal: Option<&crypt::Key>,
    listed: &HashMap<String, String>,
    history: &mut Option<Recorder>,
    out: &mut Converted,
) -> io::Result<()> {
    let other = other_path(f);
    if other.exists() && !settle_both(root, f, &other, listed, history, out)? {
        return Ok(());
    }
    out.add(copy_over(root, f, seal, listed)?);
    remove_source(f)
}

/// A file written under its other name.
struct Changed {
    at: PathBuf,
    /// The SHA-256 to list for it.
    sum: String,
    /// The file's plain name when it no longer matched its checksum before it was changed.
    damaged: Option<String>,
}

/// What became of one file changed side by side: None when it was not begun; otherwise its
/// copy, and whether the file itself was then deleted.
type Outcome = Option<io::Result<(Changed, io::Result<()>)>>;

impl Converted {
    fn add(&mut self, c: Changed) {
        self.damaged.extend(c.damaged);
        self.fresh.insert(c.at, c.sum);
    }
}

/// Seals (`seal`) or opens one file under its other name, which must be free. The file itself
/// is left for the caller to delete.
fn copy_over(
    root: &Path,
    f: &Path,
    seal: Option<&crypt::Key>,
    listed: &HashMap<String, String>,
) -> io::Result<Changed> {
    let copied = copy_hashed(f, &plain_path(f), seal)?;
    let name = rel(root, f);
    Ok(match listed.get(&name) {
        Some(was) if *was != copied.source_sum => Changed {
            at: copied.at,
            sum: was.clone(),
            damaged: Some(rel(root, &plain_path(f))),
        },
        _ => Changed {
            at: copied.at,
            sum: copied.sum,
            damaged: None,
        },
    })
}

/// Both names of a file are there: `f`, in the form to change, and `other`, already in the
/// form wanted. The same file twice: `f` goes. Two different files: the newer stays as the
/// latest copy and the older moves into a history run, so neither is lost. True when `f` is
/// that newer copy and still has to be converted.
fn settle_both(
    root: &Path,
    f: &Path,
    other: &Path,
    listed: &HashMap<String, String>,
    history: &mut Option<Recorder>,
    out: &mut Converted,
) -> io::Result<bool> {
    if plain_sha256(f)? == plain_sha256(other)? {
        let sum = sum_to_list(root, other, Some(f), listed, out)?;
        out.fresh.insert(other.to_path_buf(), sum);
        remove_source(f)?;
        return Ok(false);
    }
    if rel(root, f).starts_with(&format!("{HISTORY}/")) {
        return Err(io::Error::other(
            "it is kept twice with different contents; keep one of them and try again",
        ));
    }
    let time = |p: &Path| fs::metadata(p).and_then(|m| m.modified());
    let newer_is_f = time(f)? > time(other)?;
    let rec = match history {
        Some(rec) => rec,
        None => history.insert(Recorder::start(root, "Password change")?),
    };
    out.moved += 1;
    if newer_is_f {
        rec.move_old(other)?;
        Ok(true)
    } else {
        // The older copy goes to history in the form it has; the next round converts it there.
        rec.move_old(f)?;
        let sum = sum_to_list(root, other, None, listed, out)?;
        out.fresh.insert(other.to_path_buf(), sum);
        Ok(false)
    }
}

/// The sum to list for `kept`, the copy that stays. The backup listed it, or `same`, which
/// holds the same file under its other name: when that copy no longer matches its listed sum,
/// the old sum is kept, so Verify goes on listing the file as damaged. Otherwise its SHA-256.
fn sum_to_list(
    root: &Path,
    kept: &Path,
    same: Option<&Path>,
    listed: &HashMap<String, String>,
    out: &mut Converted,
) -> io::Result<String> {
    let first_listed = same
        .into_iter()
        .chain([kept])
        .find_map(|p| Some((p, listed.get(rel(root, p).as_str())?)));
    if let Some((p, was)) = first_listed
        && *was != sha256(p)?
    {
        out.damaged.push(rel(root, &plain_path(p)));
        return Ok(was.clone());
    }
    sha256(kept)
}

/// Points the checksums and every run's lists at each file's current name, plain or sealed.
/// Files in `fresh` were just written, with the sum to list for each. Returns the files an
/// earlier, stopped change sealed that no longer matched their sum; they keep it. Err when a
/// list could not be saved: the change is then not finished, and running it again rewrites
/// them.
fn rename_lists(
    root: &Path,
    scope: Option<Scope>,
    fresh: &HashMap<PathBuf, String>,
) -> Result<Vec<String>, String> {
    let now_named = |dir: &Path, rel: &str| {
        if dir.join(rel).exists() {
            return rel.to_string();
        }
        let other = other_name(rel);
        if dir.join(&other).exists() {
            other
        } else {
            rel.to_string()
        }
    };
    // A list that cannot be read is never taken for an empty one: its names would stay old.
    let old = load_sums(root).map_err(|e| format!("Cannot read {e}"))?;
    let mut sums = BTreeMap::new();
    let mut damaged = Vec::new();
    for (path, sum) in &old {
        // A name that is not one a backup can hold stays as it was: the app never makes one.
        let now = BackupRel::new(&now_named(root, path)).unwrap_or_else(|| path.clone());
        let at = root.at(&now);
        let new_sum = match fresh.get(&at) {
            Some(s) => s.clone(),
            None if now == *path => sum.clone(),
            // Sealed by an earlier, stopped change: what it holds must still be the file its
            // plain sum describes. Opening a sealed file checks it, so the other way is safe.
            None if is_sealed(&at) && plain_sha256(&at).is_ok_and(|p| hex(&p) != *sum) => {
                damaged.push(path.to_string());
                sum.clone()
            }
            // Renamed by an earlier, stopped change: its bytes are read again.
            None => sha256(&at).unwrap_or_else(|_| sum.clone()),
        };
        sums.insert(now, new_sum);
    }
    if sums != old {
        write_sums(root, &sums).map_err(|e| format!("Cannot save the checksums: {e}"))?;
    }
    // Files a run added may since have moved into a later run's history, so their name follows
    // the rule rather than the disk: the scope being changed to, None when the password is
    // being removed, though the password itself is still there until the end.
    let by_rule = |dir: &Path, rel: &str| {
        let now = now_named(dir, rel);
        if dir.join(&now).exists() {
            return now;
        }
        // Only the one ending the password added: "x.pbenc.pbenc" is the sealed "x.pbenc".
        let plain = plain_rel(rel).to_string();
        match scope {
            Some(s) if protects(s, &plain) => format!("{plain}.{}", crypt::EXT),
            _ => plain,
        }
    };
    rename_in_runs(root, &by_rule, fresh)?;
    Ok(damaged)
}

/// Points a backup's lists at its files as they are now: for a backup unpacked from an
/// archive, whose files are all plain. `fresh` gives the SHA-256 of each file unpacked.
pub fn relist(root: &Path, fresh: &HashMap<PathBuf, String>) -> Result<(), String> {
    let scope = lock_of(root).ok().flatten().map(|l| l.scope);
    rename_lists(root, scope, fresh).map(drop)
}

/// Words for files that no longer matched their checksum before they were converted.
fn damaged_note(damaged: &[String]) -> String {
    if damaged.is_empty() {
        return String::new();
    }
    format!(
        " {}, for example {}; Verify will keep listing {}.",
        changed_since_backup(damaged.len()),
        damaged
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", "),
        if damaged.len() == 1 { "it" } else { "them" }
    )
}

/// Words for older copies moved into history because two copies of a file were found.
fn moved_note(moved: usize) -> String {
    match moved {
        0 => String::new(),
        n => format!(
            " {} had an older copy beside a newer one; the older {} kept as an older version.",
            files(n),
            if n == 1 { "is" } else { "are" }
        ),
    }
}

/// Words for half-written copies of an earlier run that could not be removed.
fn stale_note(stale: &[PathBuf]) -> String {
    stale_staging_note(stale).map_or_else(String::new, |note| format!(" {note}"))
}

/// Seals the backup's files for its password's scope: on a new password, after the scope
/// changed, or to finish a change that was stopped.
pub fn protect(root: &Path, report: &dyn Fn(Msg)) -> Result<String, String> {
    protect_until(root, report, &|| false)
}

/// `protect` that also ends when `stop` says so, for a tool with its own Stop button.
pub fn protect_until(
    root: &Path,
    report: &dyn Fn(Msg),
    stop: &dyn Fn() -> bool,
) -> Result<String, String> {
    protect_paused(root, report, stop, &paused_by_button)
}

/// Whether the job's Pause button is down.
fn paused_by_button() -> bool {
    Cancel::current().paused()
}

/// `protect_until` that waits while `paused` says so.
fn protect_paused(
    root: &Path,
    report: &dyn Fn(Msg),
    stop: &dyn Fn() -> bool,
    paused: &dyn Fn() -> bool,
) -> Result<String, String> {
    if locked(root) {
        report(Msg::Locked(root.to_path_buf()));
        return Err(JobError::Locked.into());
    }
    let lock = lock_of(root)?.ok_or("This backup has no password.")?;
    set_pending(root, Some(Pending::Protect))?;
    let done = convert(root, Some(lock.scope), report, stop, paused)?;
    set_pending(root, None)?;
    let what = match lock.scope {
        Scope::Data => "Contacts, calls, messages and calendar are",
        Scope::All => "Everything copied from the phone is",
    };
    Ok(format!(
        "{what} protected by the password. {} changed.{}{}{}",
        files(done.done),
        damaged_note(&done.damaged),
        moved_note(done.moved),
        stale_note(&done.stale)
    ))
}

/// Opens every sealed file of the backup, then removes its password. The password stays
/// while any sealed file is left, since without it that file could never be opened again.
pub fn unprotect(root: &Path, report: &dyn Fn(Msg)) -> Result<String, String> {
    if locked(root) {
        report(Msg::Locked(root.to_path_buf()));
        return Err(JobError::Locked.into());
    }
    set_pending(root, Some(Pending::Remove))?;
    let done = convert(root, None, report, &|| false, &paused_by_button)?;
    let left = backup_files_all(root)?
        .into_iter()
        .filter(|f| is_sealed(f))
        .count();
    if left > 0 {
        return Err(format!(
            "{} {} still protected, so the password was kept. Press Finish now on the backup to try again.",
            files(left),
            if left == 1 { "is" } else { "are" }
        ));
    }
    drop_password(root)?;
    Ok(format!(
        "The password is removed. {} {} opened; the backup is ordinary files again.{}{}{}",
        files(done.done),
        were(done.done),
        damaged_note(&done.damaged),
        moved_note(done.moved),
        stale_note(&done.stale)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::{CHECKSUMS, verify};
    use crate::disk::{After, Killable, cut_off, is_staging};
    use crate::library::file_as_of;
    use crate::password::lock::{forget, has_password, set_password, set_scope, unlock};
    use crate::store::read_text;
    use std::time::{Duration, UNIX_EPOCH};

    /// A backup folder, deleted and its key forgotten when the test ends.
    struct Backup(tempfile::TempDir);

    impl Backup {
        fn new() -> Backup {
            Backup(tempfile::tempdir().unwrap())
        }
        fn path(&self) -> &Path {
            self.0.path()
        }
        /// A second folder holding the same files, with their times.
        fn copy(&self) -> Backup {
            let to = Backup::new();
            for f in walk(self.path(), |_| false).files {
                let at = to.path().join(&f.rel);
                fs::create_dir_all(at.parent().unwrap()).unwrap();
                fs::copy(&f.path, &at).unwrap();
                let time = fs::metadata(&f.path).unwrap().modified().unwrap();
                let copy = fs::File::options().write(true).open(&at).unwrap();
                copy.set_modified(time).unwrap();
            }
            to
        }
        fn text(&self, rel: &str) -> String {
            read_text(&self.path().join(rel)).unwrap().to_string()
        }
    }

    impl Drop for Backup {
        fn drop(&mut self) {
            forget(self.path());
        }
    }

    /// One backup run named `name`, writing `files` into the latest folder and keeping the
    /// copies it replaces.
    fn run(root: &Path, name: &str, files: &[(&str, &str)]) {
        crate::library::backup(root, name, 0, files);
    }

    fn set_time(path: &Path, secs: u64) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }

    #[test]
    fn a_damaged_copy_moved_into_history_keeps_its_listed_sum() {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("data/sms.txt", "one")]);
        let plain = root.join("data/sms.txt");
        fs::write(&plain, "onX").unwrap();
        set_time(&plain, 1_700_000_100);
        set_password(root, "pw", Scope::Data).unwrap();
        // A newer copy, sealed, beside the older damaged plain copy, as a backup after a stopped Lock leaves it.
        let sealed = root.join("data/sms.txt.pbenc");
        fs::write(
            &sealed,
            crate::store::stored_bytes(Some(&key(root).unwrap()), &sealed, b"two").unwrap(),
        )
        .unwrap();
        set_time(&sealed, 1_700_000_200);

        let said = protect(root, &|_| {}).unwrap();

        assert!(said.contains("Verify will keep listing it."), "{said}");
        let older = file_as_of(root, Some("r1"), "data/sms.txt")
            .unwrap()
            .unwrap();
        assert_eq!(*read_text(&older).unwrap(), "onX");
    }

    #[test]
    fn pause_holds_every_file_until_it_is_cleared() {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("data/a.txt", "a"), ("data/b.txt", "b")]);
        set_password(root, "pw", Scope::Data).unwrap();
        let sealed_any = || {
            ["data/a.txt.pbenc", "data/b.txt.pbenc"]
                .iter()
                .any(|p| root.join(p).exists())
        };
        let looks = std::cell::Cell::new(0);
        let changed_while_paused = std::cell::Cell::new(false);
        // Down for its first three looks, then cleared.
        let paused = || {
            looks.set(looks.get() + 1);
            let down = looks.get() <= 3;
            if down && sealed_any() {
                changed_while_paused.set(true);
            }
            down
        };

        protect_paused(root, &|_| {}, &|| false, &paused).unwrap();

        assert!(looks.get() > 3);
        assert!(!changed_while_paused.get());
        assert!(root.join("data/a.txt.pbenc").exists());
        assert!(root.join("data/b.txt.pbenc").exists());
    }

    #[test]
    fn a_custom_stop_ends_a_paused_change_without_resuming() {
        let b = Backup::new();
        let root = b.path().to_path_buf();
        run(&root, "r1", &[("data/a.txt", "a"), ("data/b.txt", "b")]);
        set_password(&root, "pw", Scope::Data).unwrap();
        let cancel = Cancel::new();
        cancel.pause(true);
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let worker_root = root.clone();
        let worker_stop = std::sync::Arc::clone(&stop);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _job = worker_cancel.enter();
            let report = |m: Msg| {
                if matches!(m, Msg::Progress { .. }) {
                    let _ = started_tx.send(());
                }
            };
            let r = protect_until(&worker_root, &report, &|| {
                worker_stop.load(Ordering::Relaxed)
            });
            let _ = done_tx.send(r);
        });

        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the change did not begin");
        stop.store(true, Ordering::Relaxed);
        assert!(cancel.paused());
        let r = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the change did not stop while paused");
        worker.join().unwrap();

        let e = r.unwrap_err();
        assert!(e.starts_with("You stopped it"), "{e}");
        assert!(root.join("data/a.txt").exists());
        assert!(!root.join("data/a.txt.pbenc").exists());
    }

    #[test]
    fn many_files_are_changed_side_by_side_and_back_without_losing_any() {
        let b = Backup::new();
        let root = b.path();
        let texts: Vec<(String, String)> = (0..40)
            .map(|i| (format!("files/DCIM/{i:02}.jpg"), format!("photo {i}")))
            .collect();
        let files: Vec<(&str, &str)> = texts.iter().map(|(p, t)| (&**p, &**t)).collect();
        run(root, "r1", &files);
        set_password(root, "pw", Scope::All).unwrap();

        protect(root, &|_| {}).unwrap();

        for (p, t) in &texts {
            assert!(!root.join(p).exists(), "{p}");
            assert!(root.join(format!("{p}.{}", crypt::EXT)).exists(), "{p}");
            assert_eq!(b.text(p), *t);
        }
        assert!(verify(root, &|_| {}).is_ok());
        unprotect(root, &|_| {}).unwrap();
        for (p, t) in &texts {
            assert_eq!(b.text(p), *t);
        }
        assert!(verify(root, &|_| {}).is_ok());
    }

    #[test]
    fn turns_protection_on_wider_and_off_without_losing_anything() {
        let b = Backup::new();
        let root = b.path();
        run(
            root,
            "r1",
            &[("files/DCIM/a.jpg", "photo"), ("data/sms.txt", "one")],
        );
        run(
            root,
            "r2",
            &[("data/sms.txt", "two"), ("data/calls.txt", "c")],
        );
        set_time(&root.join("files/DCIM/a.jpg"), 1_700_000_000);
        let read = |v: Option<&str>, p: &str| read_text(&file_as_of(root, v, p).unwrap().unwrap());

        set_password(root, "pw", Scope::Data).unwrap();
        let said = protect(root, &|_| {}).unwrap();
        assert!(said.starts_with("Contacts, calls, messages and calendar are protected"));
        assert!(root.join("data/sms.txt.pbenc").exists() && !root.join("data/sms.txt").exists());
        assert!(root.join("files/DCIM/a.jpg").exists());
        assert!(root.join("history/r2/data/sms.txt.pbenc").exists());
        assert!(verify(root, &|_| {}).is_ok(), "{:?}", verify(root, &|_| {}));
        assert_eq!(*read(Some("r1"), "data/sms.txt").unwrap(), "one");
        assert_eq!(*read(None, "data/sms.txt").unwrap(), "two");
        assert_eq!(file_as_of(root, Some("r1"), "data/calls.txt"), Ok(None));
        assert_eq!(lock_of(root).unwrap().unwrap().pending, None);

        set_scope(root, Scope::All).unwrap();
        protect(root, &|_| {}).unwrap();
        let photo = root.join("files/DCIM/a.jpg.pbenc");
        assert_eq!(
            fs::metadata(&photo).unwrap().modified().unwrap(),
            UNIX_EPOCH + Duration::from_secs(1_700_000_000)
        );
        assert!(verify(root, &|_| {}).is_ok());

        let said = unprotect(root, &|_| {}).unwrap();
        assert!(said.starts_with("The password is removed."), "{said}");
        assert!(!has_password(root));
        assert_eq!(
            fs::read_to_string(root.join("files/DCIM/a.jpg")).unwrap(),
            "photo"
        );
        assert_eq!(
            fs::read_to_string(root.join("data/sms.txt")).unwrap(),
            "two"
        );
        assert!(verify(root, &|_| {}).is_ok());
        assert_eq!(*read(Some("r1"), "data/sms.txt").unwrap(), "one");
    }

    #[test]
    fn removing_the_password_gives_files_no_longer_kept_their_plain_names() {
        let b = Backup::new();
        let root = b.path();
        run(
            root,
            "r1",
            &[("data/old.txt", "gone"), ("data/sms.txt", "one")],
        );
        set_password(root, "pw", Scope::Data).unwrap();
        protect(root, &|_| {}).unwrap();
        // Gone from the backup since, so only the rule says what its name is.
        fs::remove_file(root.join("data/old.txt.pbenc")).unwrap();
        let listed = || fs::read_to_string(root.join("history/r1/run.json")).unwrap();
        assert!(listed().contains("data/old.txt.pbenc"), "{}", listed());

        unprotect(root, &|_| {}).unwrap();

        assert!(!listed().contains(".pbenc"), "{}", listed());
        assert!(listed().contains("data/old.txt"), "{}", listed());
    }

    #[test]
    fn a_name_ending_in_pbenc_loses_only_the_ending_the_password_added() {
        let b = Backup::new();
        let root = b.path();
        run(
            root,
            "r1",
            &[("data/old.txt", "gone"), ("data/sms.txt", "one")],
        );
        set_password(root, "pw", Scope::Data).unwrap();
        protect(root, &|_| {}).unwrap();
        // A file saved as "old.pbenc" by some other tool, sealed once more and since gone.
        fs::remove_file(root.join("data/old.txt.pbenc")).unwrap();
        let run_json = root.join("history/r1/run.json");
        let text = fs::read_to_string(&run_json).unwrap();
        fs::write(
            &run_json,
            text.replace("data/old.txt.pbenc", "data/old.pbenc.pbenc"),
        )
        .unwrap();

        unprotect(root, &|_| {}).unwrap();

        let listed = fs::read_to_string(&run_json).unwrap();
        assert!(listed.contains("\"data/old.pbenc\""), "{listed}");
        assert!(!listed.contains("\"data/old\""), "{listed}");
    }

    #[test]
    fn unreadable_checksums_stop_the_change_before_any_file_is_sealed() {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("files/DCIM/a.jpg", "photo")]);
        set_password(root, "pw", Scope::All).unwrap();
        fs::write(root.join(CHECKSUMS), [0xff, b'\n']).unwrap();

        let e = protect(root, &|_| {}).unwrap_err();

        assert!(e.starts_with("Cannot read") && e.contains(CHECKSUMS), "{e}");
        assert!(root.join("files/DCIM/a.jpg").exists());
        assert_eq!(fs::read(root.join(CHECKSUMS)).unwrap(), [0xff, b'\n']);
    }

    #[test]
    fn a_copy_left_by_a_crash_before_the_delete_is_tidied() {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("files/DCIM/a.jpg", "photo")]);
        set_password(root, "pw", Scope::All).unwrap();
        protect(root, &|_| {}).unwrap();
        fs::write(root.join("files/DCIM/a.jpg"), "photo").unwrap();

        protect(root, &|_| {}).unwrap();

        assert!(!root.join("files/DCIM/a.jpg").exists());
        assert_eq!(b.text("files/DCIM/a.jpg"), "photo");
        assert!(verify(root, &|_| {}).is_ok());
    }

    #[test]
    fn removing_the_password_opens_hidden_and_part_files() {
        let b = Backup::new();
        let root = b.path();
        run(
            root,
            "r1",
            &[
                ("files/.hidden/a.jpg", "hidden"),
                ("files/.nomedia", ""),
                ("files/Download/movie.mp4", "movie"),
                ("files/Download/movie.mp4.part", "partial download"),
            ],
        );
        set_password(root, "pw", Scope::All).unwrap();
        protect(root, &|_| {}).unwrap();
        assert!(root.join("files/.hidden/a.jpg.pbenc").exists());
        assert!(root.join("files/Download/movie.mp4.part.pbenc").exists());

        unprotect(root, &|_| {}).unwrap();

        let plain = |p: &str| fs::read_to_string(root.join(p)).unwrap();
        assert_eq!(plain("files/.hidden/a.jpg"), "hidden");
        assert_eq!(plain("files/.nomedia"), "");
        assert_eq!(plain("files/Download/movie.mp4"), "movie");
        assert_eq!(plain("files/Download/movie.mp4.part"), "partial download");
        assert!(verify(root, &|_| {}).is_ok());
    }

    #[test]
    fn finishing_a_stopped_protect_keeps_a_newer_copy_from_a_backup() {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("files/db.crypt14", "monday")]);
        set_password(root, "pw", Scope::All).unwrap();
        set_pending(root, Some(Pending::Protect)).unwrap();
        // A backup during the stopped change wrote the newer copy sealed beside the old one.
        set_time(&root.join("files/db.crypt14"), 1_700_000_100);
        fs::write(
            root.join("files/db.crypt14.pbenc"),
            crate::store::stored_bytes(
                Some(&key(root).unwrap()),
                &root.join("files/db.crypt14.pbenc"),
                b"tuesday",
            )
            .unwrap(),
        )
        .unwrap();
        set_time(&root.join("files/db.crypt14.pbenc"), 1_700_000_200);

        let said = protect(root, &|_| {}).unwrap();

        assert!(said.contains("older copy"), "{said}");
        assert_eq!(b.text("files/db.crypt14"), "tuesday");
        assert!(!root.join("files/db.crypt14").exists());
        let older = file_as_of(root, Some("r1"), "files/db.crypt14")
            .unwrap()
            .unwrap();
        assert_eq!(*read_text(&older).unwrap(), "monday");
    }

    #[test]
    fn a_newer_plain_copy_wins_over_an_older_sealed_one() {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("data/sms.txt", "new")]);
        set_password(root, "pw", Scope::Data).unwrap();
        fs::write(
            root.join("data/sms.txt.pbenc"),
            crate::store::stored_bytes(
                Some(&key(root).unwrap()),
                &root.join("data/sms.txt.pbenc"),
                b"old",
            )
            .unwrap(),
        )
        .unwrap();
        set_time(&root.join("data/sms.txt.pbenc"), 1_700_000_100);
        set_time(&root.join("data/sms.txt"), 1_700_000_200);

        protect(root, &|_| {}).unwrap();

        assert_eq!(b.text("data/sms.txt"), "new");
        assert!(!root.join("data/sms.txt").exists());
        let kept: Vec<_> = runs(root)
            .into_iter()
            .flat_map(|r| r.replaced)
            .map(|r| r.path)
            .collect();
        assert_eq!(kept, ["data/sms.txt.pbenc"]);
    }

    #[test]
    fn a_file_damaged_before_protecting_still_fails_verify() {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("data/sms.txt", "hello")]);
        fs::write(root.join("data/sms.txt"), "hellp").unwrap();
        set_password(root, "pw", Scope::Data).unwrap();

        let said = protect(root, &|_| {}).unwrap();

        assert!(said.contains("data/sms.txt"), "{said}");
        let err = verify(root, &|_| {}).unwrap_err();
        assert!(err.contains("data/sms.txt.pbenc"), "{err}");
    }

    #[test]
    fn a_damaged_file_found_twice_after_a_stopped_change_stays_flagged() {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("data/sms.txt", "hello")]);
        set_password(root, "pw", Scope::Data).unwrap();
        // Damaged on disk, then sealed by a change that stopped before the plain copy went.
        fs::write(root.join("data/sms.txt"), "hellp").unwrap();
        fs::write(
            root.join("data/sms.txt.pbenc"),
            crate::store::stored_bytes(
                Some(&key(root).unwrap()),
                &root.join("data/sms.txt.pbenc"),
                b"hellp",
            )
            .unwrap(),
        )
        .unwrap();
        set_pending(root, Some(Pending::Protect)).unwrap();

        let said = protect(root, &|_| {}).unwrap();

        assert!(said.contains("data/sms.txt"), "{said}");
        let err = verify(root, &|_| {}).unwrap_err();
        assert!(err.contains("data/sms.txt.pbenc"), "{err}");
    }

    #[test]
    fn a_file_renamed_by_a_stopped_change_keeps_its_old_sum_when_damaged() {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("data/sms.txt", "hello")]);
        set_password(root, "pw", Scope::Data).unwrap();
        // Damaged on disk, then sealed and its plain copy deleted by a change that stopped
        // before the checksums were renamed.
        fs::write(
            root.join("data/sms.txt.pbenc"),
            crate::store::stored_bytes(
                Some(&key(root).unwrap()),
                &root.join("data/sms.txt.pbenc"),
                b"hellp",
            )
            .unwrap(),
        )
        .unwrap();
        fs::remove_file(root.join("data/sms.txt")).unwrap();
        set_pending(root, Some(Pending::Protect)).unwrap();

        let said = protect(root, &|_| {}).unwrap();

        assert!(said.contains("data/sms.txt"), "{said}");
        let err = verify(root, &|_| {}).unwrap_err();
        assert!(err.contains("data/sms.txt.pbenc"), "{err}");
    }

    #[test]
    fn a_read_only_file_is_converted() {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("data/sms.txt", "hello")]);
        let mut perms = fs::metadata(root.join("data/sms.txt"))
            .unwrap()
            .permissions();
        perms.set_readonly(true);
        fs::set_permissions(root.join("data/sms.txt"), perms).unwrap();
        set_password(root, "pw", Scope::Data).unwrap();

        protect(root, &|_| {}).unwrap();

        assert!(!root.join("data/sms.txt").exists());
        assert_eq!(b.text("data/sms.txt"), "hello");
    }

    #[test]
    fn a_list_that_cannot_be_saved_keeps_the_change_unfinished() {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("data/sms.txt", "one")]);
        run(root, "r2", &[("data/sms.txt", "two")]);
        set_password(root, "pw", Scope::Data).unwrap();
        // A folder where run.json should be: it can be neither replaced nor written.
        fs::remove_file(root.join("history/r2/run.json")).unwrap();
        fs::create_dir(root.join("history/r2/run.json")).unwrap();
        fs::write(root.join("history/r2/run.json/x"), "").unwrap();
        // Its log names a file it added, whose name the change must update in its record.
        let added = r#"{"added": {"path": "data/sms.txt", "size": 3}}"#;
        fs::write(root.join("history/r2/run.log"), format!("{added}\n")).unwrap();
        // The run with no readable run.json still lists its copy, so it is renamed.
        let r2 = runs(root).into_iter().find(|r| r.name == "r2").unwrap();
        assert_eq!(r2.replaced[0].path, "data/sms.txt");

        assert!(protect(root, &|_| {}).is_err());

        assert_eq!(
            lock_of(root).unwrap().unwrap().pending,
            Some(Pending::Protect)
        );
    }

    #[test]
    fn the_password_stays_while_a_sealed_file_is_left() {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("data/sms.txt", "one")]);
        set_password(root, "pw", Scope::Data).unwrap();
        protect(root, &|_| {}).unwrap();
        // Unreadable to this backup's key: it cannot be opened, so it stays sealed.
        fs::write(
            root.join("data/other.txt.pbenc"),
            crate::store::stored_bytes(
                Some(&crypt::Key::random()),
                &root.join("data/other.txt.pbenc"),
                b"x",
            )
            .unwrap(),
        )
        .unwrap();

        assert!(unprotect(root, &|_| {}).is_err());

        assert!(has_password(root));
        assert_eq!(
            fs::read_to_string(root.join("data/sms.txt")).unwrap(),
            "one"
        );
    }

    #[test]
    fn a_locked_backup_asks_first() {
        let b = Backup::new();
        let root = b.path();
        set_password(root, "pw", Scope::Data).unwrap();
        forget(root);
        let asked = std::cell::Cell::new(false);
        let r = protect(root, &|m| asked.set(matches!(m, Msg::Locked(_))));
        assert_eq!(r, Err(JobError::Locked.into()));
        assert!(asked.get());
        assert!(unprotect(root, &|_| {}).is_err());
        assert!(has_password(root));
    }

    /// The files of [`with_older_versions`]: (version, path, contents), None being the latest.
    const FILES: [(Option<&str>, &str, &str); 3] = [
        (Some("r1"), "files/DCIM/a.jpg", "photo"),
        (None, "files/DCIM/a.jpg", "photo, edited"),
        (None, "files/empty.txt", ""),
    ];

    /// A backup made by two runs, whose files are [`FILES`].
    fn with_older_versions() -> Backup {
        let b = Backup::new();
        let made_by = |run: Option<&str>| {
            FILES
                .iter()
                .filter(|f| f.0 == run)
                .map(|f| (f.1, f.2))
                .collect::<Vec<_>>()
        };
        run(b.path(), "r1", &made_by(Some("r1")));
        run(b.path(), "r2", &made_by(None));
        b
    }

    /// The phone's files in the backup under any name, the older copies too: all but its own lists.
    fn saved(root: &Path) -> Vec<PathBuf> {
        // NTFS-3G keeps a deleted file open as .fuse_hidden for a moment: list again once.
        let mut files = backup_files_all(root)
            .or_else(|_| backup_files_all(root))
            .unwrap();
        files.retain(|f| !f.ends_with("run.json") && !f.ends_with("run.log"));
        files
    }

    /// Every file of [`FILES`] reads as it was, through whichever of its names is there.
    fn assert_all_read(root: &Path, at: &str) {
        for (version, path, text) in FILES {
            let found = file_as_of(root, version, path)
                .unwrap()
                .unwrap_or_else(|| panic!("{at}: {version:?} lost {path}"));
            let read = read_text(&found).unwrap_or_else(|| panic!("{at}: cannot read {path}"));
            assert_eq!(*read, text, "{at}: {version:?} {path}");
        }
    }

    /// The app starts again: no key is in memory. The password opens the backup when there is
    /// one, and when there is none, no file is sealed.
    fn start_again(root: &Path, at: &str) {
        forget(root);
        if has_password(root) {
            unlock(root, "pw").unwrap_or_else(|e| panic!("{at}: {e}"));
        } else {
            let mut sealed = saved(root);
            sealed.retain(|f| is_sealed(f));
            assert!(sealed.is_empty(), "{at}: no password opens {sealed:?}");
        }
    }

    /// The change is finished: every file has one name, sealed or not as `sealed` says, and
    /// matches the checksum listed for it. With a password, no half-written copy is left beside
    /// them either: one made while the password was removed would be open to anyone.
    fn assert_finished(root: &Path, sealed: bool, at: &str) {
        assert_all_read(root, at);
        assert!(!sealed || half_copies(root).is_empty(), "{at}");
        let files = saved(root);
        assert!(
            files.iter().all(|f| is_sealed(f) == sealed),
            "{at}: {files:?}"
        );
        assert_eq!(files.len(), FILES.len(), "{at}: {files:?}");
        let said = verify(root, &|_| {});
        assert!(
            said.as_ref().is_ok_and(|s| s.starts_with("All ")),
            "{at}: {said:?}"
        );
        let pending = lock_of(root).unwrap().map(|l| l.pending);
        assert_eq!(pending, sealed.then_some(None), "{at}");
    }

    /// Runs `change` on a copy of the backup `made` makes, with each of its write steps failing in
    /// turn: first alone, then with all after it. `check` gets the backup each time and words for
    /// where it was cut. Returns how many steps the change has.
    fn at_every_step(
        made: fn() -> Backup,
        change: fn(&Path) -> Result<String, String>,
        check: fn(&Path, &str),
    ) -> usize {
        let sweep = move |after: After| {
            let base = made();
            let steps = (0..).find(|&n| {
                let b = base.copy();
                start_again(b.path(), "a copy");
                let (said, cut) = cut_off(n, after, || change(b.path()));
                let at = format!("step {n}, {after:?}");
                assert!(cut || said.is_ok(), "{at}: {said:?}");
                check(b.path(), &at);
                !cut
            });
            steps.unwrap()
        };
        // Side by side, as each waits on the drive most of the time.
        std::thread::scope(|s| {
            let after = s.spawn(move || sweep(After::Fails));
            let steps = sweep(After::Works);
            after.join().unwrap();
            steps
        })
    }

    /// Gives the backup its password and seals its files, as the app does on Lock.
    fn lock_all(root: &Path) -> Result<String, String> {
        if !has_password(root) {
            set_password(root, "pw", Scope::All)?;
        }
        protect(root, &|_| {})
    }

    #[test]
    fn a_password_turned_on_with_any_write_failing_loses_nothing_and_finishes_next_time() {
        let steps = at_every_step(with_older_versions, lock_all, |root, at| {
            start_again(root, at);
            assert_all_read(root, at);

            lock_all(root).unwrap_or_else(|e| panic!("{at}: {e}"));
            start_again(root, at);

            assert_finished(root, true, at);
        });

        assert!(steps > 8 * FILES.len(), "only {steps} steps were cut");
    }

    #[test]
    fn a_password_turned_off_with_any_write_failing_loses_nothing_and_finishes_next_time() {
        let locked = || {
            let b = with_older_versions();
            lock_all(b.path()).unwrap();
            b
        };
        let steps = at_every_step(
            locked,
            |root| unprotect(root, &|_| {}),
            |root, at| {
                start_again(root, at);
                assert_all_read(root, at);

                if has_password(root) {
                    unprotect(root, &|_| {}).unwrap_or_else(|e| panic!("{at}: {e}"));
                }

                assert_finished(root, false, at);
            },
        );

        assert!(steps > 8 * FILES.len(), "only {steps} steps were cut");
    }

    #[test]
    fn two_copies_of_a_file_both_stay_when_any_write_of_finishing_a_password_fails() {
        let steps = at_every_step(two_copies, lock_all, |root, at| {
            start_again(root, at);
            assert_eq!(held(root), ["monday", "tuesday"], "{at}");

            lock_all(root).unwrap_or_else(|e| panic!("{at}: {e}"));

            assert_both_copies(root, true, at);
        });

        assert!(steps > 10, "only {steps} steps were cut");
    }

    /// A backup whose password was being turned on when it stopped, and that was then backed up
    /// again: the plain copy of its file is older than the sealed one.
    fn two_copies() -> Backup {
        let b = Backup::new();
        let root = b.path();
        run(root, "r1", &[("files/db.crypt14", "monday")]);
        set_password(root, "pw", Scope::All).unwrap();
        set_pending(root, Some(Pending::Protect)).unwrap();
        set_time(&root.join("files/db.crypt14"), 1_700_000_100);
        let sealed = root.join("files/db.crypt14.pbenc");
        let newer =
            crate::store::stored_bytes(Some(&key(root).unwrap()), &sealed, b"tuesday").unwrap();
        fs::write(&sealed, newer).unwrap();
        set_time(&sealed, 1_700_000_200);
        b
    }

    /// What the copies in the backup hold, each text once.
    fn held(root: &Path) -> Vec<String> {
        let mut all: Vec<String> = saved(root)
            .iter()
            .map(|f| read_text(f).unwrap().to_string())
            .collect();
        all.sort();
        all.dedup();
        all
    }

    /// The change to [`two_copies`] is finished: the newer copy is the latest and the older one
    /// the older version, both sealed or not as `sealed` says.
    fn assert_both_copies(root: &Path, sealed: bool, at: &str) {
        assert_eq!(held(root), ["monday", "tuesday"], "{at}");
        let read = |version| {
            let found = file_as_of(root, version, "files/db.crypt14").unwrap();
            read_text(&found.unwrap()).unwrap().to_string()
        };
        assert_eq!(read(None), "tuesday", "{at}");
        assert_eq!(read(Some("r1")), "monday", "{at}");
        let files = saved(root);
        assert_eq!(files.len(), 2, "{at}: {files:?}");
        assert!(
            files.iter().all(|f| is_sealed(f) == sealed),
            "{at}: {files:?}"
        );
    }

    /// Has `app` do its job on a copy of the backup `made` makes, killed at each of its steps in
    /// turn. After each, the app starts again and the user does one of the two things they can do
    /// then: `finish` the change or `undo` it. Each gets the backup as the killed app left it
    /// and words for where that was. `safe_steps` leading steps are known to be killed by the
    /// test's own step check. Returns how many steps the job has.
    fn killed_at_every_step(
        app: &Killable,
        made: fn() -> Backup,
        finish: fn(&Path, &str),
        undo: fn(&Path, &str),
        safe_steps: usize,
    ) -> usize {
        let sweep = |choice: &str, next: fn(&Path, &str)| {
            let base = made();
            app.each_step(
                None,
                safe_steps,
                |_| base.copy(),
                |b| b.path(),
                |n, b, killed| {
                    let at = format!("killed at step {n}, then {choice}");
                    start_again(b.path(), &at);
                    next(b.path(), &at);
                    assert_tidied(b.path(), &at);
                    killed
                },
            )
        };
        std::thread::scope(|s| {
            let undone = s.spawn(|| sweep("undone", undo));
            let steps = sweep("finished", finish);
            assert_eq!(undone.join().unwrap(), steps);
            steps
        })
    }

    /// What the killed app left half written is gone once the next backup or restore has begun.
    fn assert_tidied(root: &Path, at: &str) {
        assert!(remove_stale_staging(root).is_empty(), "{at}");
        assert_eq!(half_copies(root), Vec::<PathBuf>::new(), "{at}");
    }

    /// The copies left half written anywhere in the backup.
    fn half_copies(dir: &Path) -> Vec<PathBuf> {
        // The lock of the folder is no copy: a killed app leaves it, and the next run that
        // locks the folder takes it over (`disk::lock_backup`).
        let lock = crate::disk::staging_path(dir, "lock");
        let mut left = Vec::new();
        for e in fs::read_dir(dir).unwrap().map(Result::unwrap) {
            if e.file_type().unwrap().is_dir() {
                left.extend(half_copies(&e.path()));
            } else if is_staging(&e.file_name().to_string_lossy()) && e.path() != lock {
                left.push(e.path());
            }
        }
        left
    }

    /// A copy a killed app left, open to anyone, held by another program: it cannot go, so the
    /// message names it and the backup is not taken for wholly protected. Windows only: Linux
    /// lets a file be removed while another program has it open.
    #[cfg(windows)]
    #[test]
    fn a_half_copy_that_cannot_be_removed_is_named_when_the_files_are_sealed() {
        use std::os::windows::fs::OpenOptionsExt;
        let b = with_older_versions();
        let root = b.path();
        let left = root.join("files/DCIM/.phone-backup-999999-0.part");
        fs::write(&left, "photo, ed").unwrap();
        let held = fs::File::options()
            .read(true)
            .share_mode(1)
            .open(&left)
            .unwrap();

        let said = lock_all(root).unwrap();
        assert!(said.contains("could not be removed"), "{said}");
        assert!(said.contains(".phone-backup-999999-0.part"), "{said}");

        drop(held);
        let said = lock_all(root).unwrap();
        assert!(!said.contains("could not be removed"), "{said}");
        assert!(!left.exists());
    }

    /// Every copy of a file of [`FILES`] in the backup, under either of its names, reads as it
    /// was: a file there both plain and sealed is the same file twice.
    fn assert_every_copy_whole(root: &Path, at: &str) {
        assert_all_read(root, at);
        for f in saved(root) {
            let name = rel(root, &plain_path(&f));
            // The only older version was replaced by the second run, so is in its history.
            let (version, path) = match name.strip_prefix("history/r2/") {
                Some(path) => (Some("r1"), path),
                None => (None, name.as_str()),
            };
            let text = FILES.iter().find(|f| (f.0, f.1) == (version, path));
            let read = read_text(&f).unwrap_or_else(|| panic!("{at}: cannot read {f:?}"));
            assert_eq!(Some(read.as_str()), text.map(|f| f.2), "{at}: {f:?}");
        }
    }

    /// While any file is not as the password file says, sealed or not, that file also says a change
    /// is unfinished, so the app offers to finish it.
    fn assert_half_done_is_marked(root: &Path, at: &str) {
        let Some(lock) = lock_of(root).unwrap() else {
            return;
        };
        let wants = |f: &Path| protects(lock.scope, &rel(root, &plain_path(f)));
        let mut wrong = saved(root);
        wrong.retain(|f| is_sealed(f) != wants(f));
        assert!(
            wrong.is_empty() || lock.pending.is_some(),
            "{at}: {wrong:?}"
        );
    }

    #[test]
    fn a_new_password_or_scope_is_unfinished_until_the_files_are_sealed() {
        let b = with_older_versions();
        let root = b.path();
        let pending = || lock_of(root).unwrap().unwrap().pending;

        set_password(root, "pw", Scope::Data).unwrap();
        assert_eq!(pending(), None, "nothing in data/ to seal");
        set_scope(root, Scope::All).unwrap();
        assert_eq!(pending(), Some(Pending::Protect));
        protect(root, &|_| {}).unwrap();
        assert_eq!(pending(), None);

        unprotect(root, &|_| {}).unwrap();
        set_password(root, "pw", Scope::All).unwrap();
        assert_eq!(pending(), Some(Pending::Protect));
    }

    /// Takes the password off, when it is on.
    fn unlock_all(root: &Path, at: &str) {
        if has_password(root) {
            unprotect(root, &|_| {}).unwrap_or_else(|e| panic!("{at}: {e}"));
        }
    }

    /// Makes one file read-only, as some programs save theirs: Windows may then want it made
    /// writable before it is deleted, which is one more place to be killed at.
    fn make_read_only(path: &Path) {
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(path, perms).unwrap();
    }

    #[test]
    fn a_password_turned_on_and_killed_at_any_step_can_be_finished_or_undone() {
        let app = Killable::new(
            "password::protect::tests::a_password_turned_on_and_killed_at_any_step_can_be_finished_or_undone",
            |root| {
                make_read_only(&root.join("files/DCIM/a.jpg"));
                lock_all(root).unwrap();
            },
        );
        let steps = killed_at_every_step(
            &app,
            with_older_versions,
            |root, at| {
                assert_every_copy_whole(root, at);
                assert_half_done_is_marked(root, at);
                lock_all(root).unwrap_or_else(|e| panic!("{at}: {e}"));
                start_again(root, at);
                assert_finished(root, true, at);
            },
            |root, at| {
                assert_every_copy_whole(root, at);
                assert_half_done_is_marked(root, at);
                unlock_all(root, at);
                start_again(root, at);
                assert_finished(root, false, at);
            },
            8 * FILES.len() + 1,
        );

        assert!(steps > 8 * FILES.len(), "only {steps} steps were tried");
    }

    #[test]
    fn a_password_turned_off_and_killed_at_any_step_can_be_finished_or_undone() {
        let app = Killable::new(
            "password::protect::tests::a_password_turned_off_and_killed_at_any_step_can_be_finished_or_undone",
            |root| {
                make_read_only(&root.join("files/DCIM/a.jpg.pbenc"));
                start_again(root, "the app to kill");
                unprotect(root, &|_| {}).unwrap();
            },
        );
        let steps = killed_at_every_step(
            &app,
            || {
                let b = with_older_versions();
                lock_all(b.path()).unwrap();
                b
            },
            |root, at| {
                assert_every_copy_whole(root, at);
                assert_half_done_is_marked(root, at);
                unlock_all(root, at);
                start_again(root, at);
                assert_finished(root, false, at);
            },
            |root, at| {
                assert_every_copy_whole(root, at);
                assert_half_done_is_marked(root, at);
                lock_all(root).unwrap_or_else(|e| panic!("{at}: {e}"));
                start_again(root, at);
                assert_finished(root, true, at);
            },
            8 * FILES.len() + 1,
        );

        assert!(steps > 8 * FILES.len(), "only {steps} steps were tried");
    }

    #[test]
    fn two_copies_of_a_file_both_stay_when_finishing_a_password_is_killed_at_any_step() {
        let app = Killable::new(
            "password::protect::tests::two_copies_of_a_file_both_stay_when_finishing_a_password_is_killed_at_any_step",
            |root| {
                start_again(root, "the app to kill");
                lock_all(root).unwrap();
            },
        );
        let steps = killed_at_every_step(
            &app,
            two_copies,
            |root, at| {
                assert_eq!(held(root), ["monday", "tuesday"], "{at}");
                lock_all(root).unwrap_or_else(|e| panic!("{at}: {e}"));
                assert_both_copies(root, true, at);
            },
            |root, at| {
                assert_eq!(held(root), ["monday", "tuesday"], "{at}");
                unlock_all(root, at);
                assert_both_copies(root, false, at);
            },
            11,
        );

        assert!(steps > 10, "only {steps} steps were tried");
    }

    #[test]
    fn removing_a_password_keeps_damage_shown_when_checksum_folder_capitals_differ() {
        let b = Backup::new();
        let root = b.path();
        if !crate::disk::ignores_case(root) {
            return;
        }
        run(root, "r1", &[("files/DCIM/a.jpg", "good")]);
        set_password(root, "pw", Scope::All).unwrap();
        protect(root, &|_| {}).unwrap();
        // Write a 2.1.2-style wrong-capitals checksum line whose sum no longer matches the file.
        fs::write(
            root.join(crate::backup::CHECKSUMS),
            format!("{}  files/dcim/a.jpg.pbenc\n", "0".repeat(64)),
        )
        .unwrap();

        let _ = unprotect(root, &|_| {}).unwrap();

        let checked = crate::backup::verify(root, &|_| {}).unwrap_err();
        assert!(checked.contains("changed"), "{checked}");
    }

    /// Timing runs: `cargo speed`.
    mod speed {
        use super::*;
        use std::time::Instant;

        /// A password put on, then taken off, a backup of 5,000 small files.
        #[test]
        #[ignore = "timing run"]
        fn password_on_and_off_5_000_small_files() {
            let b = Backup::new();
            let root = b.path();
            let texts: Vec<(String, String)> = (0..5_000)
                .map(|i| {
                    (
                        format!("files/DCIM/{:02}/{i:04}.jpg", i / 500),
                        format!("photo {i}"),
                    )
                })
                .collect();
            let files: Vec<(&str, &str)> = texts.iter().map(|(p, t)| (&**p, &**t)).collect();
            run(root, "r1", &files);
            set_password(root, "pw", Scope::All).unwrap();

            let started = Instant::now();
            protect(root, &|_| {}).unwrap();
            let on = started.elapsed();
            let started = Instant::now();
            unprotect(root, &|_| {}).unwrap();
            let off = started.elapsed();

            println!("password: 5,000 small files: on {on:?}, off {off:?}");
        }
    }
}
