//! Renaming, deleting and merging saved backups.

use crate::backup::{CHECKSUMS, RENAMED, REPORT, RESTORE_REPORT, renamed, sums_lost, update_sums};
use crate::disk::{recycle, safe_name, same_file, write_whole};
use crate::job::{LOCKED, Msg, stopped};
use crate::library::history::{HISTORY, runs};
use crate::library::saved;
use crate::password::{LOCK, Scope, lock_of, locked};
use crate::store::{copy_plain, is_sealed, plain_path, plain_sha256, seal_in, stored};
use crate::words::{count, files, were};
use std::fs;
use std::path::{Path, PathBuf};

/// Gives a backup folder a new name in the same place. Returns its new path.
pub fn rename_backup(path: &Path, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Type a name.".into());
    }
    if safe_name(name) != name {
        return Err(r#"Windows does not allow that name. Leave out \ / : * ? " < > | and do not end it with a dot."#.into());
    }
    let new = path.with_file_name(name);
    if new.exists() {
        return Err("A folder with that name is already there.".into());
    }
    fs::rename(path, &new).map_err(|e| {
        format!("Windows could not rename it: {e}. Close any window showing files from it and try again.")
    })?;
    Ok(new)
}

/// Moves a backup folder to the Recycle Bin. When the folder is too big for the bin, or its
/// drive has none, Windows asks before deleting it for good.
pub fn delete_backup(path: &Path) -> Result<String, String> {
    // Never anything but a backup, whatever the caller passes.
    if saved(path).is_none() {
        return Err("This folder is not a phone backup, so it was left alone.".into());
    }
    recycle(path)?;
    if path.exists() {
        return Err(format!(
            "Part of {} could not be deleted. Close any window showing files from it and try again.",
            path.display()
        ));
    }
    Ok(format!("Moved {} to the Recycle Bin.", path.display()))
}

/// Copies every file of backup `from` into backup `into`. A file already there with the same
/// bytes is skipped; one with different bytes is never replaced: the copy gets " (2)", " (3)"...
/// The reports are left out (each backup keeps its own), and so are older versions: they
/// describe `from` and would not match `into`'s files. Returns what it did, in plain words.
pub fn merge_backups(from: &Path, into: &Path, report: &dyn Fn(Msg)) -> Result<String, String> {
    if saved(from).is_none() || saved(into).is_none() {
        return Err("Both folders must be phone backups.".into());
    }
    if from == into {
        return Err("Choose two different backups.".into());
    }
    for b in [from, into] {
        if locked(b) {
            report(Msg::Locked(b.to_path_buf()));
            return Err(LOCKED.into());
        }
    }
    // Protected files must stay protected: the target's password has to cover them too.
    let scope = |b: &Path| lock_of(b).map(|l| l.map(|l| l.scope));
    let (from_scope, into_scope) = (scope(from)?, scope(into)?);
    let covered = matches!(
        (from_scope, into_scope),
        (None, _) | (_, Some(Scope::All)) | (Some(Scope::Data), Some(Scope::Data))
    );
    if !covered {
        return Err("The backup you copy from has a password. Give the other backup a password that protects as much first, so the copied files stay protected.".into());
    }
    let mut todo = Vec::new();
    let mut stack = vec![from.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)
            .map_err(|e| format!("Cannot open {}: {e}", dir.display()))?
            .flatten()
        {
            let path = entry.path();
            if dir == from && entry.file_name() == HISTORY {
                continue;
            }
            // A link to a folder is not followed: one pointing back up would never end.
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(path);
            } else if entry.file_type().is_ok_and(|t| t.is_file())
                && !(dir == from
                    && [REPORT, RESTORE_REPORT, RENAMED, CHECKSUMS, LOCK]
                        .contains(&&*entry.file_name().to_string_lossy()))
            {
                todo.push(path);
            }
        }
    }
    let (mut copied, mut same, mut renamed_n) = (0, 0, 0);
    let mut kept_names = Vec::new();
    let mut targets = Vec::new();
    // Copied files get sums whichever way the merge ends.
    let sums = |targets: &[PathBuf]| update_sums(into, &[], targets, report);
    for (n, src) in todo.iter().enumerate() {
        if stopped() {
            let _ = sums(&targets);
            return Err(format!(
                "You stopped copying. {} copied so far stay in the backup.",
                files(copied + renamed_n)
            ));
        }
        // Sealed files are copied by their own name, sealed again or not as `into` needs.
        let plain = plain_path(src);
        let rel = plain.strip_prefix(from).unwrap_or(&plain);
        report(Msg::Progress {
            done: n,
            total: todo.len(),
            now: rel.display().to_string(),
        });
        let first = into.join(rel);
        let mut target = first.clone();
        let mut k = 1;
        let free = loop {
            let Some(there) = stored(&target) else {
                break true;
            };
            let same = if is_sealed(src) || is_sealed(&there) {
                matches!((plain_sha256(src), plain_sha256(&there)), (Ok(a), Ok(b)) if a == b)
            } else {
                same_file(src, &there)
            };
            if same {
                break false;
            }
            k += 1;
            let stem = first.file_stem().unwrap_or_default().to_string_lossy();
            target = first.with_file_name(match first.extension() {
                Some(ext) => format!("{stem} ({k}).{}", ext.to_string_lossy()),
                None => format!("{stem} ({k})"),
            });
        };
        if !free {
            same += 1;
            continue;
        }
        if let Some(dir) = target.parent()
            && let Err(e) = fs::create_dir_all(dir)
        {
            let _ = sums(&targets);
            return Err(format!("Cannot write in {}: {e}", dir.display()));
        }
        let copy = seal_in(into, &target).and_then(|seal| copy_plain(src, &target, seal.as_ref()));
        match copy {
            Ok(at) => targets.push(at),
            Err(e) => {
                // A half-written copy would later read as "already there".
                let _ = fs::remove_file(&target);
                let _ = sums(&targets);
                return Err(format!("Could not copy {}: {e}", src.display()));
            }
        }
        if k == 1 {
            copied += 1;
            kept_names.push(rel.to_string_lossy().replace('\\', "/"));
        } else {
            renamed_n += 1;
        }
    }
    // Files that kept their name keep their real phone name too; " (2)" copies restore as named.
    let mut map = renamed(into);
    for (local, remote) in renamed(from) {
        if kept_names.contains(&local) {
            map.entry(local).or_insert(remote);
        }
    }
    let names = write_whole(
        &into.join(RENAMED),
        map.iter()
            .map(|(l, r)| format!("{l}\t{r}\n"))
            .collect::<String>()
            .as_bytes(),
    );
    let sums = sums(&targets);
    let mut msg = format!(
        "Copied {}. {} {} already there.",
        files(copied + renamed_n),
        files(same),
        were(same)
    );
    let older = runs(from).len();
    if older > 0 {
        msg += &format!(
            " Its {} older {} stay in {}, since they belong to that backup.",
            count(older),
            if older == 1 { "version" } else { "versions" },
            from.display()
        );
    }
    if renamed_n > 0 {
        msg += &format!(
            " {} had the same name as a different file, so {} saved with \" (2)\" added.",
            files(renamed_n),
            if renamed_n == 1 {
                "it was"
            } else {
                "they were"
            }
        );
    }
    if let Err(e) = names {
        msg += &format!(
            " The list of renamed files could not be saved ({e}), so a restore may use the Windows names."
        );
    }
    if let Err(e) = sums {
        msg += &format!(" {}", sums_lost(&e));
    }
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::folder_size;
    use crate::password::{forget, set_password};
    use crate::store::{read_file, write_file};

    #[test]
    fn merges_backups_without_overwriting() {
        let root =
            std::env::temp_dir().join(format!("phone-backup-merge-test-{}", std::process::id()));
        let (a, b) = (root.join("Old_A"), root.join("New_B"));
        fs::create_dir_all(a.join("files/DCIM")).unwrap();
        fs::create_dir_all(b.join("files/DCIM")).unwrap();
        fs::write(a.join("files/DCIM/same.jpg"), "same").unwrap();
        fs::write(b.join("files/DCIM/same.jpg"), "same").unwrap();
        fs::write(a.join("files/DCIM/clash.jpg"), "from a").unwrap();
        fs::write(b.join("files/DCIM/clash.jpg"), "from b").unwrap();
        fs::write(a.join("files/DCIM/new.jpg"), "new").unwrap();
        fs::write(a.join(REPORT), "a's report").unwrap();
        fs::write(b.join(REPORT), "b's report").unwrap();
        fs::write(a.join(CHECKSUMS), "a's sums").unwrap();
        let msg = merge_backups(&a, &b, &|_| {}).unwrap();
        // Running it again changes nothing: every file is now already there.
        let again = merge_backups(&a, &b, &|_| {}).unwrap();
        let read = |p: &str| fs::read_to_string(b.join(p)).unwrap();
        let checks = (
            read("files/DCIM/clash.jpg"),
            read("files/DCIM/clash (2).jpg"),
            read("files/DCIM/new.jpg"),
            read(REPORT),
            fs::read_to_string(a.join("files/DCIM/clash.jpg")).unwrap(),
        );
        // A's sums are not copied as a file; B's list gains the copied files.
        let sums = (b.join("checksums (2).sha256").exists(), read(CHECKSUMS));
        let refused = merge_backups(&a, &root, &|_| {});
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(checks.0, "from b");
        assert_eq!(checks.1, "from a");
        assert_eq!(checks.2, "new");
        assert_eq!(checks.3, "b's report");
        assert_eq!(checks.4, "from a");
        assert!(!sums.0);
        assert!(
            sums.1.contains("new.jpg") && sums.1.contains("clash (2).jpg"),
            "{}",
            sums.1
        );
        assert!(
            msg.starts_with("Copied 2 files. 1 file was already there."),
            "{msg}"
        );
        assert!(again.starts_with("Copied 0 files. 3 files were"), "{again}");
        assert!(refused.is_err());
    }

    #[test]
    fn copies_between_protected_backups_keep_files_protected() {
        let root = std::env::temp_dir().join(format!("pb-merge-sealed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (a, b, plain) = (root.join("A_1"), root.join("B_2"), root.join("C_3"));
        for d in [&a, &b, &plain] {
            fs::create_dir_all(d.join("files")).unwrap();
            fs::create_dir_all(d.join("data")).unwrap();
        }
        set_password(&a, "a", Scope::Data).unwrap();
        set_password(&b, "b", Scope::Data).unwrap();
        write_file(&a, &a.join("data/sms.txt"), b"from a").unwrap();
        write_file(&b, &b.join("data/sms.txt"), b"from b").unwrap();
        write_file(&a, &a.join("data/same.txt"), b"same").unwrap();
        write_file(&b, &b.join("data/same.txt"), b"same").unwrap();
        fs::write(a.join("files/x.jpg"), "photo").unwrap();
        fs::write(plain.join("data/calls.txt"), "plain calls").unwrap();

        // A protected backup never copies into one that would hold its data plain.
        let refused = merge_backups(&a, &plain, &|_| {}).unwrap_err();
        assert!(refused.contains("has a password"), "{refused}");
        assert!(!plain.join("data/sms.txt").exists());

        let msg = merge_backups(&a, &b, &|_| {}).unwrap();
        assert!(msg.starts_with("Copied 2 files. 1 file was"), "{msg}");
        // Sealed again with B's key, and kept apart from B's own sms.txt.
        assert_eq!(read_file(&b.join("data/sms (2).txt")).unwrap(), b"from a");
        assert_eq!(read_file(&b.join("data/sms.txt")).unwrap(), b"from b");
        assert!(b.join("data/sms (2).txt.pbenc").exists());
        assert_eq!(fs::read(b.join("files/x.jpg")).unwrap(), b"photo");
        // B's password file is its own.
        assert_ne!(
            fs::read(a.join(LOCK)).unwrap(),
            fs::read(b.join(LOCK)).unwrap()
        );
        // A plain backup's data is sealed when copied into a protected one.
        merge_backups(&plain, &b, &|_| {}).unwrap();
        assert!(b.join("data/calls.txt.pbenc").exists());
        assert!(!b.join("data/calls.txt").exists());
        assert_eq!(
            read_file(&b.join("data/calls.txt")).unwrap(),
            b"plain calls"
        );

        // A backup whose password was not entered asks for it first.
        forget(&a);
        let asked = std::cell::Cell::new(false);
        let err = merge_backups(&a, &b, &|m| {
            asked.set(asked.get() | matches!(m, Msg::Locked(_)))
        })
        .unwrap_err();
        assert_eq!(err, LOCKED);
        assert!(asked.get());
        forget(&b);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn renames_and_deletes_backups() {
        let root =
            std::env::temp_dir().join(format!("phone-backup-tidy-test-{}", std::process::id()));
        let (a, b, other) = (
            root.join("Pixel 8_A"),
            root.join("Pixel 8_B"),
            root.join("Notes"),
        );
        for d in [a.join("files"), b.join("files"), other.clone()] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(a.join("files/x.jpg"), "12345").unwrap();
        fs::write(other.join("keep.txt"), "keep").unwrap();
        let size = folder_size(&a);
        let taken = rename_backup(&a, "Pixel 8_B");
        let bad = rename_backup(&a, "Mum: old");
        let moved = rename_backup(&a, " Mum's old phone ").unwrap();
        let not_backup = delete_backup(&other);
        let deleted = delete_backup(&moved);
        let left = (moved.exists(), b.exists(), other.join("keep.txt").exists());
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(size, 5);
        assert!(taken.is_err() && bad.is_err());
        assert_eq!(moved, root.join("Mum's old phone"));
        assert!(not_backup.is_err());
        assert!(deleted.is_ok(), "{deleted:?}");
        // Only the chosen backup went; its neighbour and the other folder stayed.
        assert_eq!(left, (false, true, true));
    }
}
