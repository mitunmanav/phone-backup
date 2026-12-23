//! Signatures of the lists a backup with a password keeps beside its files: its checksum file
//! and the record of each version in its history. Each is signed with a key made from the
//! backup's data key, kept in [`SIGNED_LISTS`], so a list changed by someone without the
//! password (to match files they swapped or changed) is caught once the backup is unlocked.
//!
//! Fail closed: once a backup's password file is signed (2.1.1 and later sign it, and refuse
//! one whose signature was taken off), every list it keeps is signed too. There, a list with
//! no signature, or a signature file that is gone or cannot be read, counts as
//! [`ListCheck::Changed`], so deleting the signature is no way round it. A list with no
//! signature is taken as it is only in a backup whose password file is not signed yet: one
//! from before 2.1.1, whose lists are signed the first time its password file is. Saving a
//! list while locked takes its old signature away rather than leave one that no longer
//! matches; no job does that (a backup asks for the password first).

use crate::disk::{AtUnlock, BackupRel, BackupRoot, at_unlock, delete, write_whole};
use crate::password::crypt;
use crate::password::lock::{has_password, hex, key, signs_lists, unhex};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// The file at the top of a backup that holds the signatures, one `<hex>  <list>` line each.
pub const SIGNED_LISTS: &str = "checksums.sig";

/// What checking a list against its signature found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ListCheck {
    /// Signed, and the signature matches.
    Signed,
    /// No signature, in a backup without a password or one whose password file is from before
    /// 2.1.1 and not signed yet.
    #[default]
    Unsigned,
    /// Signed, but the backup is locked, so the signature cannot be checked.
    Locked,
    /// Signed, and the list was changed since; or not signed, in a backup whose password file
    /// is signed.
    Changed,
}

/// The signatures each backup folder of this run can drop, by list: those of what a list held
/// before it was saved. They go with the next save of the signature file, whichever list it is
/// for, and the last ones when the job ends. Only what is named here goes, so an entry left from
/// a job that could not tidy up can never take the signature of a list as it is now. Held
/// while the signature file is read, changed and written, so one change goes at a time.
static OUTDATED: Mutex<BTreeMap<PathBuf, Sigs>> = Mutex::new(BTreeMap::new());

/// Signatures by the list they are for.
type Sigs = BTreeMap<String, Vec<String>>;

/// The folder `root` as [`OUTDATED`] names it, so one folder named two ways counts as one.
fn folder(root: &Path) -> PathBuf {
    std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

/// Saves the list `name` of the backup `root` with `write`, and signs `bytes`, what it saves,
/// when the backup is unlocked. The new signature is added beside the old one before the list
/// is written, and the old one goes after, so a crash in between leaves a list that one of them
/// still matches: never one that counts as changed for a save this app made. The old one goes in
/// the save that adds the next list's new one, and the last when the job lets go of the backup's
/// lock ([`end_job`]): the file is then written once for each list, not twice. With no job on
/// the backup it goes at once. What a crash left behind is dropped by the next job's first save.
/// A backup that is locked cannot sign: its old signature goes first, so the list is not taken
/// as signed for what it held before, and it then counts as changed (see the top of this file).
pub(crate) fn save_signed(
    root: &Path,
    name: &str,
    bytes: &[u8],
    write: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let mut write = Some(write);
    let write = |_| write.take().map_or(Ok(()), |write| write());
    save_all_signed(root, &[name], |_| bytes, write).map_err(|(_, e)| e)
}

/// [`save_signed`] for several lists, each saved with `write` holding what `bytes` gives for it,
/// both by its place in `names`. The new signatures of all of them are added in one save before
/// the first list is written, so a crash part way leaves each list, saved or not yet, with a
/// signature it matches. The old ones go together after the last. On an error, the place of the
/// list it came at; the lists after it are not written, and the old signatures of those that were
/// go all the same.
pub(crate) fn save_all_signed<B: AsRef<[u8]>>(
    root: &Path,
    names: &[&str],
    bytes: impl Fn(usize) -> B,
    mut write: impl FnMut(usize) -> io::Result<()>,
) -> Result<(), (usize, io::Error)> {
    // Asked before OUTDATED is taken: the end of a job takes them in this order too.
    let job = at_unlock(root, end_job);
    let mut outdated = OUTDATED.lock().unwrap_or_else(PoisonError::into_inner);
    let outdated = outdated.entry(folder(root)).or_default();
    let mut sigs = read_sigs(root);
    let Some(key) = has_password(root).then(|| key(root)).flatten() else {
        for (i, name) in names.iter().enumerate() {
            let unsigned = match sigs.remove(*name) {
                Some(_) => save_sigs(root, &sigs),
                None => Ok(()),
            };
            unsigned.and_then(|()| write(i)).map_err(|e| (i, e))?;
        }
        return Ok(());
    };
    if job == AtUnlock::First {
        for (name, held) in sigs.iter().filter(|(_, held)| held.len() > 1) {
            let old = no_longer_signed(root, name, held, &key);
            outdated.entry(name.clone()).or_default().extend(old);
        }
    }
    let mut added = false;
    let mut signed = Vec::with_capacity(names.len());
    for (i, name) in names.iter().enumerate() {
        let new = hex(&crypt::sign_list(&key, name, bytes(i).as_ref()));
        let held = sigs.entry((*name).to_string()).or_default();
        if is_gone(root, name) {
            // What is signed is a list that is gone, as when a run was deleted: its name is free.
            let old = no_longer_signed(root, name, held, &key);
            held.retain(|sig| !old.contains(sig));
        }
        if let Some(old) = outdated.get_mut(*name) {
            old.retain(|sig| *sig != new);
        }
        if !held.contains(&new) {
            held.push(new.clone());
            added = true;
        }
        signed.push(new);
    }
    if added {
        drop_sigs(&mut sigs, outdated);
        save_sigs(root, &sigs).map_err(|e| (0, e))?;
        outdated.clear();
    }
    let mut done = Ok(());
    for (i, (name, new)) in names.iter().zip(&signed).enumerate() {
        if let Err(e) = write(i) {
            done = Err((i, e));
            break;
        }
        let old = sigs.remove(*name).unwrap_or_default().into_iter();
        outdated
            .entry((*name).to_string())
            .or_default()
            .extend(old.filter(|sig| sig != new));
    }
    let dropped = match job {
        AtUnlock::NotHeld => drop_outdated(root, outdated),
        AtUnlock::First | AtUnlock::Again => Ok(()),
    };
    let last = names.len().saturating_sub(1);
    done.and(dropped.map_err(|e| (last, e)))
}

/// Drops what the job that ends now left to drop, just before the lock of `root` goes. When it
/// cannot be saved, the old signatures stay beside the new ones, as after a crash: no list
/// counts as changed for it, and the next job drops them.
fn end_job(root: &Path) {
    let mut outdated = OUTDATED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(mut outdated) = outdated.remove(&folder(root)) {
        let _ = drop_outdated(root, &mut outdated);
    }
}

/// Saves the signatures of `root` without the `outdated` ones, when it holds any.
fn drop_outdated(root: &Path, outdated: &mut Sigs) -> io::Result<()> {
    if outdated.values().any(|old| !old.is_empty()) {
        let mut sigs = read_sigs(root);
        if drop_sigs(&mut sigs, outdated) {
            save_sigs(root, &sigs)?;
        }
    }
    outdated.clear();
    Ok(())
}

/// Takes the `outdated` signatures out of `sigs`. True when any was there.
fn drop_sigs(sigs: &mut Sigs, outdated: &Sigs) -> bool {
    let count = |sigs: &Sigs| sigs.values().map(Vec::len).sum::<usize>();
    let before = count(sigs);
    for (name, old) in outdated {
        if let Some(held) = sigs.get_mut(name) {
            held.retain(|sig| !old.contains(sig));
        }
    }
    sigs.retain(|_, held| !held.is_empty());
    count(sigs) != before
}

/// Those of `held`, the signatures of the list `name`, that do not match the list as it is on
/// the drive. None of them when it cannot be read, and none when none matches a list that is
/// there: someone else changed it, and which of them was its own cannot be told.
fn no_longer_signed(root: &Path, name: &str, held: &[String], key: &crypt::Key) -> Vec<String> {
    let Some(path) = BackupRel::new(name).map(|rel| root.at(&rel)) else {
        return Vec::new();
    };
    // A list that is not there stands for an empty one, as the checksums are signed.
    let (bytes, there) = match std::fs::read(&path) {
        Ok(bytes) => (bytes, true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (Vec::new(), false),
        Err(_) => return Vec::new(),
    };
    let (good, old): (Vec<_>, Vec<_>) = held
        .iter()
        .cloned()
        .partition(|sig| matches(key, name, &bytes, sig));
    match good.is_empty() && there {
        true => Vec::new(),
        false => old,
    }
}

/// True when the list `name` of `root` is known not to be there.
fn is_gone(root: &Path, name: &str) -> bool {
    BackupRel::new(name).is_some_and(|rel| {
        std::fs::symlink_metadata(root.at(&rel)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
    })
}

/// True when `sig` is the signature of `bytes` as the list `name`.
fn matches(key: &crypt::Key, name: &str, bytes: &[u8], sig: &str) -> bool {
    unhex(sig).is_some_and(|sig| crypt::signed_list(key, name, bytes, &sig))
}

/// Checks `bytes`, the list `name` of the backup `root` as read now, against its signature.
pub(crate) fn check_list(root: &Path, name: &str, bytes: &[u8]) -> ListCheck {
    let sigs = read_sigs(root).remove(name);
    if sigs.is_none() && !signs_lists(root) {
        return ListCheck::Unsigned;
    }
    let Some(key) = key(root) else {
        return ListCheck::Locked;
    };
    let signs = |sig: &String| matches(&key, name, bytes, sig);
    match sigs.is_some_and(|sigs| sigs.iter().any(signs)) {
        true => ListCheck::Signed,
        false => ListCheck::Changed,
    }
}

/// Removes the signatures of the lists `gone` names, in one save, as when the runs whose records
/// they are were deleted.
pub(crate) fn forget_signatures_of(root: &Path, gone: impl Fn(&str) -> bool) -> io::Result<()> {
    let _saving = OUTDATED.lock().unwrap_or_else(PoisonError::into_inner);
    let mut sigs = read_sigs(root);
    let before = sigs.len();
    sigs.retain(|name, _| !gone(name));
    if sigs.len() != before {
        save_sigs(root, &sigs)?;
    }
    Ok(())
}

/// Removes every signature, as when the backup's password is removed or set anew.
pub(crate) fn forget_signatures(root: &Path) -> io::Result<()> {
    let _saving = OUTDATED.lock().unwrap_or_else(PoisonError::into_inner);
    match delete(&root.at(&BackupRel::fixed(SIGNED_LISTS))) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The signatures saved for `root`, by list: one each, or
/// more while a job that saves lists runs. A line
/// that does not read is left out.
fn read_sigs(root: &Path) -> Sigs {
    let text = std::fs::read(root.at(&BackupRel::fixed(SIGNED_LISTS))).unwrap_or_default();
    let mut sigs: Sigs = BTreeMap::new();
    for line in String::from_utf8_lossy(&text).lines() {
        let Some((sig, name)) = line.split_once("  ") else {
            continue;
        };
        if sig.len() == 64 && unhex(sig).is_some() && !name.is_empty() {
            sigs.entry(name.to_string())
                .or_default()
                .push(sig.to_string());
        }
    }
    sigs
}

/// Saves `sigs` whole, or removes the file when there are none.
fn save_sigs(root: &Path, sigs: &Sigs) -> io::Result<()> {
    let path = root.at(&BackupRel::fixed(SIGNED_LISTS));
    if sigs.is_empty() {
        return match delete(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let text: String = sigs
        .iter()
        .flat_map(|(name, sigs)| sigs.iter().map(move |sig| format!("{sig}  {name}\n")))
        .collect();
    write_whole(&path, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{After, Killable, at_each_step, cut_off, lock_backup};
    use crate::password::{Scope, forget, set_password, unlock};

    fn saved(root: &Path, name: &str, bytes: &[u8]) {
        save_signed(root, name, bytes, || write_whole(&root.join(name), bytes)).unwrap();
    }

    #[test]
    fn a_list_saved_while_unlocked_checks_until_it_is_changed() {
        let dir = tempfile::tempdir().unwrap();
        set_password(dir.path(), "pw", Scope::All).unwrap();
        saved(dir.path(), "checksums.sha256", b"one");

        assert_eq!(
            check_list(dir.path(), "checksums.sha256", b"one"),
            ListCheck::Signed
        );
        assert_eq!(
            check_list(dir.path(), "checksums.sha256", b"two"),
            ListCheck::Changed
        );
        forget(dir.path());
        assert_eq!(
            check_list(dir.path(), "checksums.sha256", b"two"),
            ListCheck::Locked
        );
        unlock(dir.path(), "pw").unwrap();
        assert_eq!(
            check_list(dir.path(), "checksums.sha256", b"two"),
            ListCheck::Changed
        );
        forget(dir.path());
    }

    #[test]
    fn a_list_saved_while_locked_counts_as_changed() {
        let dir = tempfile::tempdir().unwrap();
        set_password(dir.path(), "pw", Scope::All).unwrap();
        saved(dir.path(), "checksums.sha256", b"one");
        forget(dir.path());

        saved(dir.path(), "checksums.sha256", b"two");

        unlock(dir.path(), "pw").unwrap();
        assert_eq!(
            check_list(dir.path(), "checksums.sha256", b"two"),
            ListCheck::Changed
        );
        forget(dir.path());
    }

    #[test]
    fn a_save_cut_off_after_the_list_is_written_does_not_count_as_changed() {
        let dir = tempfile::tempdir().unwrap();
        set_password(dir.path(), "pw", Scope::All).unwrap();
        saved(dir.path(), "checksums.sha256", b"one");

        let cut = save_signed(dir.path(), "checksums.sha256", b"two", || {
            write_whole(&dir.path().join("checksums.sha256"), b"two")?;
            Err(io::Error::other("the app was closed"))
        });

        assert!(cut.is_err());
        for list in [&b"one"[..], b"two"] {
            assert_eq!(
                check_list(dir.path(), "checksums.sha256", list),
                ListCheck::Signed
            );
        }
        saved(dir.path(), "checksums.sha256", b"three");
        assert_eq!(
            check_list(dir.path(), "checksums.sha256", b"two"),
            ListCheck::Changed
        );
        forget(dir.path());
    }

    #[test]
    fn a_deleted_or_unreadable_signature_file_counts_as_changed() {
        let dir = tempfile::tempdir().unwrap();
        set_password(dir.path(), "pw", Scope::All).unwrap();
        saved(dir.path(), "checksums.sha256", b"one");
        std::fs::remove_file(dir.path().join(SIGNED_LISTS)).unwrap();

        assert_eq!(
            check_list(dir.path(), "checksums.sha256", b"one"),
            ListCheck::Changed
        );
        // A folder in its place cannot be read as a file.
        std::fs::create_dir(dir.path().join(SIGNED_LISTS)).unwrap();
        assert_eq!(
            check_list(dir.path(), "checksums.sha256", b"one"),
            ListCheck::Changed
        );
        forget(dir.path());
        assert_eq!(
            check_list(dir.path(), "checksums.sha256", b"one"),
            ListCheck::Locked
        );
    }

    #[test]
    fn a_new_password_signs_a_backup_with_no_checksums_yet() {
        let dir = tempfile::tempdir().unwrap();
        set_password(dir.path(), "pw", Scope::All).unwrap();

        assert_eq!(
            check_list(dir.path(), "checksums.sha256", b""),
            ListCheck::Signed
        );
        forget(dir.path());
    }

    #[test]
    fn a_backup_without_a_password_signs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        saved(dir.path(), "checksums.sha256", b"one");

        assert!(!dir.path().join(SIGNED_LISTS).exists());
        assert_eq!(
            check_list(dir.path(), "checksums.sha256", b"one"),
            ListCheck::Unsigned
        );
    }

    #[test]
    fn one_list_signature_does_not_pass_for_another_list() {
        let dir = tempfile::tempdir().unwrap();
        set_password(dir.path(), "pw", Scope::All).unwrap();
        saved(dir.path(), "checksums.sha256", b"one");
        let sigs = std::fs::read_to_string(dir.path().join(SIGNED_LISTS)).unwrap();
        std::fs::write(
            dir.path().join(SIGNED_LISTS),
            sigs.replace("checksums.sha256", "history/r1/run.json"),
        )
        .unwrap();

        assert_eq!(
            check_list(dir.path(), "history/r1/run.json", b"one"),
            ListCheck::Changed
        );
        forget(dir.path());
    }

    /// The lists a job saves here, one after another.
    const LISTS: [&str; 3] = ["checksums.sha256", "one.json", "two.json"];

    /// How many signatures each list has, by name.
    fn sigs_of(root: &Path) -> Vec<(String, usize)> {
        read_sigs(root)
            .into_iter()
            .map(|(name, sigs)| (name, sigs.len()))
            .collect()
    }

    /// One job: each of [`LISTS`] saved holding `text`, up to the first that fails.
    fn job(root: &Path, text: &str) -> Result<(), String> {
        let _only_run = lock_backup(root)?;
        LISTS.iter().try_for_each(|name| {
            save_signed(root, name, text.as_bytes(), || {
                write_whole(&root.join(name), text.as_bytes())
            })
            .map_err(|e| e.to_string())
        })
    }

    #[test]
    fn a_job_saves_the_signatures_once_for_each_list_and_once_at_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        set_password(&root, "pw", Scope::All).unwrap();
        job(&root, "old").unwrap();
        // Each different state of the file that a step of the job finds.
        let states = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (seen, at) = (states.clone(), root.join(SIGNED_LISTS));
        let look = move || {
            let now = std::fs::read(&at).unwrap();
            if seen.borrow().last() != Some(&now) {
                seen.borrow_mut().push(now);
            }
        };

        at_each_step(look, || job(&root, "new")).unwrap();

        // As it was before the job, and once for each list; the save at the end has no step
        // after it.
        assert_eq!(states.borrow().len(), 1 + LISTS.len());
        assert_eq!(sigs_of(&root), LISTS.map(|n| (n.to_string(), 1)));
        for name in LISTS {
            assert_eq!(check_list(&root, name, b"new"), ListCheck::Signed);
            assert_eq!(check_list(&root, name, b"old"), ListCheck::Changed);
        }
        forget(&root);
    }

    #[test]
    fn a_job_cut_off_at_any_step_leaves_no_list_changed_and_the_next_one_tidies_up() {
        for after in [After::Works, After::Fails] {
            for n in 0.. {
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path();
                set_password(root, "pw", Scope::All).unwrap();
                job(root, "old").unwrap();

                let (_, cut) = cut_off(n, after, || job(root, "new"));

                for name in LISTS {
                    let list = std::fs::read(root.join(name)).unwrap();
                    let found = check_list(root, name, &list);
                    assert_eq!(found, ListCheck::Signed, "{after:?} {n} {name}");
                }
                // Another job, which saves another list only.
                let next = lock_backup(root).unwrap();
                saved(root, "three.json", b"three");
                drop(next);
                for (name, sigs) in sigs_of(root) {
                    let list = std::fs::read(root.join(&name)).unwrap();
                    assert_eq!(sigs, 1, "{after:?} {n} {name}");
                    let found = check_list(root, &name, &list);
                    assert_eq!(found, ListCheck::Signed, "{after:?} {n} {name}");
                }
                forget(root);
                if !cut {
                    break;
                }
            }
        }
    }

    /// Killed: nothing of the job is left in memory, and its lock lies in the folder.
    #[test]
    fn a_job_killed_at_any_step_leaves_no_list_changed_and_the_next_one_tidies_up() {
        let killable = Killable::new(
            "password::lists::tests::a_job_killed_at_any_step_leaves_no_list_changed_and_the_next_one_tidies_up",
            |root| {
                // Unlocking changes nothing on the drive, so no step is counted for it.
                unlock(root, "pw").unwrap();
                job(root, "new").unwrap();
            },
        );
        for n in 0.. {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            set_password(root, "pw", Scope::All).unwrap();
            job(root, "old").unwrap();

            let killed = killable.run(n, root);

            for name in LISTS {
                let list = std::fs::read(root.join(name)).unwrap();
                assert_eq!(
                    check_list(root, name, &list),
                    ListCheck::Signed,
                    "{n} {name}"
                );
            }
            let next = lock_backup(root).unwrap();
            saved(root, "three.json", b"three");
            drop(next);
            for (name, sigs) in sigs_of(root) {
                let list = std::fs::read(root.join(&name)).unwrap();
                assert_eq!(sigs, 1, "{n} {name}");
                assert_eq!(
                    check_list(root, &name, &list),
                    ListCheck::Signed,
                    "{n} {name}"
                );
            }
            forget(root);
            if !killed {
                break;
            }
        }
    }

    #[test]
    fn a_list_someone_changed_still_counts_as_changed_after_a_job_tidied_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        set_password(root, "pw", Scope::All).unwrap();
        job(root, "old").unwrap();
        // Killed after the list was saved: both signatures are there.
        let mut sigs = read_sigs(root);
        let new = hex(&crypt::sign_list(&key(root).unwrap(), "one.json", b"new"));
        sigs.get_mut("one.json").unwrap().push(new);
        save_sigs(root, &sigs).unwrap();
        write_whole(&root.join("one.json"), b"someone else's").unwrap();

        let next = lock_backup(root).unwrap();
        saved(root, "two.json", b"next");
        drop(next);

        let check = |bytes: &[u8]| check_list(root, "one.json", bytes);
        assert_eq!(check(b"someone else's"), ListCheck::Changed);
        // Which of the two it was cannot be told, so both stay.
        assert_eq!(check(b"old"), ListCheck::Signed);
        assert_eq!(check(b"new"), ListCheck::Signed);
        forget(root);
    }

    #[test]
    fn a_name_used_again_takes_no_signature_of_the_list_that_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        set_password(root, "pw", Scope::All).unwrap();
        saved(root, "one.json", b"old");
        std::fs::remove_file(root.join("one.json")).unwrap();

        let cut = save_signed(root, "one.json", b"new", || Err(io::Error::other("cut")));

        assert!(cut.is_err());
        assert_eq!(check_list(root, "one.json", b"old"), ListCheck::Changed);
        assert_eq!(check_list(root, "one.json", b"new"), ListCheck::Signed);
        forget(root);
    }
}
