//! Signatures of the lists a backup with a password keeps beside its files: its checksum file
//! and the record of each version in its history. Each is signed with a key made from the
//! backup's data key, kept in [`SIGNED_LISTS`], so a list changed by someone without the
//! password (to match files they swapped or changed) is caught once the backup is unlocked.
//!
//! A list with no signature is accepted as it is: older versions of this app sign nothing, and
//! a list saved while the backup was locked cannot be signed. Saving a list while locked
//! takes its old signature away rather than leave one that no longer matches.

use crate::disk::{BackupRel, BackupRoot, delete, write_whole};
use crate::password::crypt;
use crate::password::lock::{has_password, hex, key, unhex};
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

/// The file at the top of a backup that holds the signatures, one `<hex>  <list>` line each.
pub const SIGNED_LISTS: &str = "checksums.sig";

/// What checking a list against its signature found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ListCheck {
    /// Signed, and the signature matches.
    Signed,
    /// No signature: from an older version, saved while locked, or a backup without a password.
    #[default]
    Unsigned,
    /// Signed, but the backup is locked, so the signature cannot be checked.
    Locked,
    /// Signed, and the list was changed since.
    Changed,
}

/// One read-change-write of the signatures at a time.
static SAVING: Mutex<()> = Mutex::new(());

/// Saves the list `name` of the backup `root` with `write`, then signs `bytes`, what it saved,
/// when the backup is unlocked. Its old signature goes first, so a crash in between leaves the
/// list unsigned rather than signed for what it held before. A backup that is locked keeps the
/// list unsigned.
pub(crate) fn save_signed(
    root: &Path,
    name: &str,
    bytes: &[u8],
    write: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let _saving = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut sigs = read_sigs(root);
    if sigs.remove(name).is_some() {
        save_sigs(root, &sigs)?;
    }
    write()?;
    let Some(key) = has_password(root).then(|| key(root)).flatten() else {
        return Ok(());
    };
    sigs.insert(name.to_string(), hex(&crypt::sign_list(&key, name, bytes)));
    save_sigs(root, &sigs)
}

/// Checks `bytes`, the list `name` of the backup `root` as read now, against its signature.
pub(crate) fn check_list(root: &Path, name: &str, bytes: &[u8]) -> ListCheck {
    let Some(sig) = read_sigs(root).remove(name) else {
        return ListCheck::Unsigned;
    };
    let Some(key) = key(root) else {
        return ListCheck::Locked;
    };
    match unhex(&sig).is_some_and(|sig| crypt::signed_list(&key, name, bytes, &sig)) {
        true => ListCheck::Signed,
        false => ListCheck::Changed,
    }
}

/// Removes every signature, as when the backup's password is removed or set anew.
pub(crate) fn forget_signatures(root: &Path) -> io::Result<()> {
    let _saving = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
    match delete(&root.at(&BackupRel::fixed(SIGNED_LISTS))) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The signatures saved for `root`, by list. A line that does not read is left out, so the list
/// it was for counts as unsigned.
fn read_sigs(root: &Path) -> BTreeMap<String, String> {
    let text = std::fs::read(root.at(&BackupRel::fixed(SIGNED_LISTS))).unwrap_or_default();
    String::from_utf8_lossy(&text)
        .lines()
        .filter_map(|line| {
            let (sig, name) = line.split_once("  ")?;
            (sig.len() == 64 && unhex(sig).is_some() && !name.is_empty())
                .then(|| (name.to_string(), sig.to_string()))
        })
        .collect()
}

/// Saves `sigs` whole, or removes the file when there are none.
fn save_sigs(root: &Path, sigs: &BTreeMap<String, String>) -> io::Result<()> {
    let path = root.at(&BackupRel::fixed(SIGNED_LISTS));
    if sigs.is_empty() {
        return match delete(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let text: String = sigs
        .iter()
        .map(|(name, sig)| format!("{sig}  {name}\n"))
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
    fn a_list_saved_while_locked_is_left_unsigned() {
        let dir = tempfile::tempdir().unwrap();
        set_password(dir.path(), "pw", Scope::All).unwrap();
        saved(dir.path(), "checksums.sha256", b"one");
        forget(dir.path());

        saved(dir.path(), "checksums.sha256", b"two");

        unlock(dir.path(), "pw").unwrap();
        assert_eq!(
            check_list(dir.path(), "checksums.sha256", b"two"),
            ListCheck::Unsigned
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
}
