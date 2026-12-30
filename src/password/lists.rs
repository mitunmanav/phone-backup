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

use crate::disk::{BackupRel, BackupRoot, Inside, delete, write_whole};
use crate::password::crypt::{self, Key};
use crate::password::lock::{has_password, hex, key, signs_lists, unhex};
use std::collections::BTreeMap;
use std::io;
use std::io::Read;
use std::path::Path;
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

/// One read-change-write of the signatures at a time.
static SAVING: Mutex<()> = Mutex::new(());

/// Saves the list `name` of the backup `root` with `write`, and signs `bytes`, what it saves,
/// when the backup is unlocked. The new signature is added beside the old one before the list
/// is written, and the old one goes after, so a crash in between leaves a list that one of them
/// still matches: never one that counts as changed for a save this app made. A backup that is
/// locked cannot sign: its old signature goes first, so the list is not taken as signed for
/// what it held before, and it then counts as changed (see the top of this file).
pub(crate) fn save_signed(
    root: &Path,
    name: &str,
    bytes: &[u8],
    write: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let _saving = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut sigs = try_read_sigs(root)?;
    let Some(key) = has_password(root).then(|| key(root)).flatten() else {
        if sigs.remove(name).is_some() {
            save_sigs(root, &sigs)?;
        }
        return write();
    };
    let new = hex(&crypt::sign_list(&key, name, bytes));
    let held = sigs.entry(name.to_string()).or_default();
    if !held.contains(&new) {
        held.push(new.clone());
        save_sigs(root, &sigs)?;
    }
    write()?;
    if sigs.get(name).is_some_and(|held| held.len() > 1) {
        sigs.insert(name.to_string(), vec![new]);
        save_sigs(root, &sigs)?;
    }
    Ok(())
}

/// Signs the list `name` with `key` when it has no signature yet, leaving any signature there
/// alone so a changed list still shows as changed.
pub(crate) fn sign_missing(root: &Path, key: &Key, name: &str, bytes: &[u8]) -> io::Result<()> {
    let _saving = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut sigs = try_read_sigs(root)?;
    if sigs.contains_key(name) {
        return Ok(());
    }
    sigs.insert(
        name.to_string(),
        vec![hex(&crypt::sign_list(key, name, bytes))],
    );
    save_sigs(root, &sigs)
}

/// Checks `bytes`, the list `name` of the backup `root` as read now, against its signature.
pub(crate) fn check_list(root: &Path, name: &str, bytes: &[u8]) -> ListCheck {
    if !has_password(root) {
        return ListCheck::Unsigned;
    }
    let sigs = read_sigs(root).remove(name);
    check_sigs(root, sigs, name, bytes)
}

/// [`check_list`], reading the signatures through `inside`: never through a link or junction.
pub(crate) fn check_list_inside(inside: &Inside<'_>, name: &str, bytes: &[u8]) -> ListCheck {
    let root = inside.root();
    if !has_password(root) {
        return ListCheck::Unsigned;
    }
    let sigs = read_sigs_inside(inside).remove(name);
    check_sigs(root, sigs, name, bytes)
}

fn check_sigs(root: &Path, sigs: Option<Vec<String>>, name: &str, bytes: &[u8]) -> ListCheck {
    if sigs.is_none() && !signs_lists(root) {
        return ListCheck::Unsigned;
    }
    let Some(key) = key(root) else {
        return ListCheck::Locked;
    };
    let matches =
        |sig: &String| unhex(sig).is_some_and(|sig| crypt::signed_list(&key, name, bytes, &sig));
    match sigs.is_some_and(|sigs| sigs.iter().any(matches)) {
        true => ListCheck::Signed,
        false => ListCheck::Changed,
    }
}

/// Removes the signature of the list `name`, as when the run whose record it is was deleted.
pub(crate) fn forget_signature(root: &Path, name: &str) -> io::Result<()> {
    let _saving = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut sigs = try_read_sigs(root)?;
    if sigs.remove(name).is_some() {
        save_sigs(root, &sigs)?;
    }
    Ok(())
}

/// Removes every signature, as when the backup's password is removed or set anew.
pub(crate) fn forget_signatures(root: &Path) -> io::Result<()> {
    let _saving = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
    match delete(&root.at(&BackupRel::fixed(SIGNED_LISTS))) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The signatures saved for `root`, by list: one each, or two while a list is saved. A line
/// that does not read is left out. Err when the file is there and cannot be read.
fn try_read_sigs(root: &Path) -> io::Result<BTreeMap<String, Vec<String>>> {
    let text = match std::fs::read(root.at(&BackupRel::fixed(SIGNED_LISTS))) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    Ok(parse_sigs(&text))
}

/// [`try_read_sigs`], the file opened through `inside`: never through a link or junction.
fn try_read_sigs_inside(inside: &Inside<'_>) -> io::Result<BTreeMap<String, Vec<String>>> {
    let mut text = Vec::new();
    match inside.open(&inside.root().at(&BackupRel::fixed(SIGNED_LISTS))) {
        Ok(mut file) => {
            file.read_to_end(&mut text)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(parse_sigs(&text))
}

fn parse_sigs(text: &[u8]) -> BTreeMap<String, Vec<String>> {
    let mut sigs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in String::from_utf8_lossy(text).lines() {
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

/// [`try_read_sigs`], for checks that fail closed rather than report a read error.
fn read_sigs(root: &Path) -> BTreeMap<String, Vec<String>> {
    try_read_sigs(root).unwrap_or_default()
}

/// [`try_read_sigs_inside`], for checks that fail closed rather than report a read error.
fn read_sigs_inside(inside: &Inside<'_>) -> BTreeMap<String, Vec<String>> {
    try_read_sigs_inside(inside).unwrap_or_default()
}

/// Saves `sigs` whole, or removes the file when there are none.
fn save_sigs(root: &Path, sigs: &BTreeMap<String, Vec<String>>) -> io::Result<()> {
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
    fn sign_missing_leaves_a_mismatched_signature_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        set_password(root, "pw", Scope::All).unwrap();
        saved(root, "checksums.sha256", b"one");
        let before = std::fs::read(root.join(SIGNED_LISTS)).unwrap();

        sign_missing(
            root,
            &crate::password::key(root).unwrap(),
            "checksums.sha256",
            b"two",
        )
        .unwrap();

        assert_eq!(std::fs::read(root.join(SIGNED_LISTS)).unwrap(), before);
        assert_eq!(
            check_list(root, "checksums.sha256", b"two"),
            ListCheck::Changed
        );
        sign_missing(
            root,
            &crate::password::key(root).unwrap(),
            "history/r1/run.json",
            b"run",
        )
        .unwrap();
        assert_eq!(
            check_list(root, "history/r1/run.json", b"run"),
            ListCheck::Signed
        );
        forget(root);
    }

    #[test]
    fn signing_and_forgetting_fail_when_the_signature_file_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        set_password(root, "pw", Scope::All).unwrap();
        std::fs::remove_file(root.join(SIGNED_LISTS)).unwrap();
        std::fs::create_dir(root.join(SIGNED_LISTS)).unwrap();
        let key = crate::password::key(root).unwrap();

        assert!(save_signed(root, "checksums.sha256", b"one", || Ok(())).is_err());
        assert!(sign_missing(root, &key, "checksums.sha256", b"one").is_err());
        assert!(forget_signature(root, "checksums.sha256").is_err());
        assert_eq!(
            check_list(root, "checksums.sha256", b"one"),
            ListCheck::Changed
        );
        forget(root);
    }

    #[test]
    fn an_orphan_signature_file_without_a_password_counts_as_unsigned() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join(SIGNED_LISTS),
            format!("{}  checksums.sha256\n", "0".repeat(64)),
        )
        .unwrap();

        assert_eq!(
            check_list(root, "checksums.sha256", b"one"),
            ListCheck::Unsigned
        );
        set_password(root, "pw", Scope::All).unwrap();
        assert_eq!(check_list(root, "checksums.sha256", b""), ListCheck::Signed);
        let text = std::fs::read_to_string(root.join(SIGNED_LISTS)).unwrap();
        assert!(!text.contains(&"0".repeat(64)), "{text}");
        forget(root);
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
}
