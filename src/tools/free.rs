//! Free up space: deleting files from the phone that are safely in the backup.

use super::OnPhone;
use crate::words::{files, size};
use crate::{backup, phone, restore, store};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Phone paths, backup sizes and backup checksums of the chosen files of a backup.
pub fn chosen_on_phone(
    folder: &Path,
    chosen: &std::collections::HashSet<PathBuf>,
) -> Result<Vec<OnPhone>, String> {
    let sums = backup::read_sums(folder);
    Ok(restore::saved_files(folder, None)?
        .0
        .into_iter()
        .filter(|j| chosen.contains(&j.local))
        .map(|j| {
            // The phone holds the file itself, so a sealed copy is opened and hashed again.
            let sum = if store::is_sealed(&j.local) {
                store::plain_sha256(&j.local)
                    .map(|h| h.iter().map(|b| format!("{b:02x}")).collect())
                    .unwrap_or_default()
            } else {
                sums.get(&backup::rel(folder, &j.local))
                    .cloned()
                    .unwrap_or_default()
            };
            (j.remote, j.size, sum, j.local)
        })
        .collect())
}

/// The wanted phone files that the phone has at exactly the backup's size, from
/// `stat -c '%s %n'` output. Paths outside shared storage are never matched.
fn same_size(wanted: &[OnPhone], stat: &str) -> Vec<OnPhone> {
    let on_phone: HashMap<&str, u64> = stat
        .lines()
        .filter_map(|l| {
            let (n, p) = l.split_once(' ')?;
            Some((p, n.parse().ok()?))
        })
        .collect();
    wanted
        .iter()
        .filter(|(p, n, _, _)| safe_to_delete(p) && on_phone.get(p.as_str()) == Some(n))
        .cloned()
        .collect()
}

/// The wanted files whose SHA-256 on the phone, from `sha256sum` output, equals the backup's.
/// A file with no sum in the backup never matches, nor does a name `sha256sum` escapes.
fn same_sum(wanted: &[OnPhone], out: &str) -> Vec<OnPhone> {
    let on_phone: HashMap<&str, &str> = out
        .lines()
        .filter_map(|l| l.split_once("  "))
        .map(|(sum, p)| (p, sum))
        .collect();
    wanted
        .iter()
        .filter(|(p, _, sum, _)| !sum.is_empty() && on_phone.get(p.as_str()) == Some(&sum.as_str()))
        .cloned()
        .collect()
}

/// Only files in shared storage or an SD card, never a path that climbs out with `..`, and
/// never one with a line break, which would split the `stat` output.
fn local_copy_matches(file: &OnPhone) -> bool {
    let (_, size, sum, path) = file;
    if sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    // Reject links and Windows reparse points along the local path.
    for component in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        let Ok(meta) = fs::symlink_metadata(component) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return false;
            }
        }
    }
    // A copy sealed with the backup's password is checked by the file inside it.
    if !fs::metadata(path)
        .is_ok_and(|m| m.is_file() && store::plain_size(path, m.len()) == Some(*size))
    {
        return false;
    }
    store::plain_sha256(path).is_ok_and(|digest| {
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        hex.eq_ignore_ascii_case(sum)
    })
}

fn safe_to_delete(path: &str) -> bool {
    (path.starts_with("/sdcard/") || path.starts_with("/storage/"))
        && !path.split('/').any(|p| p == "..")
        && !path.contains(['\n', '\r'])
}

/// Of the wanted files, those the phone has with exactly the backup's contents (same size,
/// then same SHA-256), and how many it does not.
pub fn match_on_phone(serial: &str, wanted: &[OnPhone]) -> Result<(Vec<OnPhone>, usize), String> {
    if !phone::connected(serial) {
        return Err("The phone was disconnected. Plug it back in and try again.".into());
    }
    let paths: Vec<&str> = wanted
        .iter()
        .map(|(p, ..)| p.as_str())
        .filter(|p| safe_to_delete(p))
        .collect();
    let sized = same_size(
        wanted,
        &phone::shell_each(serial, "stat -c '%s %n'", &paths),
    );
    let paths: Vec<&str> = sized.iter().map(|(p, ..)| p.as_str()).collect();
    let mut found = same_sum(&sized, &phone::shell_each(serial, "sha256sum", &paths));
    found.retain(local_copy_matches);
    let left = wanted.len() - found.len();
    Ok((found, left))
}

/// Deletes the confirmed files from the phone, checking each one's contents again right
/// before, then checks that they are gone and asks the phone to refresh its Gallery.
pub fn delete_from_phone(serial: &str, confirmed: &[OnPhone]) -> Result<String, String> {
    let (mut matched, _) = match_on_phone(serial, confirmed)?;
    // Recheck the actual PC copy again after the phone check. A saved digest is not a copy.
    matched.retain(local_copy_matches);
    let paths: Vec<&str> = matched.iter().map(|(p, ..)| p.as_str()).collect();
    phone::shell_each(serial, "rm -f", &paths);
    let still: std::collections::HashSet<String> =
        phone::shell_each(serial, "stat -c '%n'", &paths)
            .lines()
            .map(String::from)
            .collect();
    // A gone phone answers `stat` with nothing, which would look like every file was deleted.
    if !phone::connected(serial) {
        return Err("The phone was disconnected while deleting. Plug it back in and choose the files again to see which are left.".into());
    }
    let gone: Vec<&OnPhone> = matched
        .iter()
        .filter(|(p, ..)| !still.contains(p))
        .collect();
    if !gone.is_empty() {
        phone::shell_each(
            serial,
            "content call --uri content://media --method scan_volume --arg",
            &["external_primary"],
        );
    }
    let bytes: u64 = gone.iter().map(|(_, n, _, _)| n).sum();
    let mut msg = format!(
        "Deleted {} from the phone, freeing {}.",
        files(gone.len()),
        size(bytes)
    );
    let kept = confirmed.len() - gone.len();
    if kept > 0 {
        msg += &format!(
            " {} stayed on the phone because they changed or could not be deleted.",
            files(kept)
        );
    }
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_missing_or_corrupted_local_copy() {
        let path =
            std::env::temp_dir().join(format!("phone-backup-local-check-{}", std::process::id()));
        fs::write(&path, b"abc").unwrap();
        let digest = backup::sha256_bytes(&path).unwrap();
        let sum: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let file = ("/sdcard/a".to_string(), 3, sum, path.clone());
        assert!(local_copy_matches(&file));
        fs::write(&path, b"xyz").unwrap();
        assert!(!local_copy_matches(&file));
        fs::remove_file(&path).unwrap();
        assert!(!local_copy_matches(&file));
    }

    #[test]
    fn deletes_only_same_size_files_in_shared_storage() {
        let wanted: Vec<OnPhone> = [
            ("/sdcard/DCIM/a b.jpg", 10),
            ("/sdcard/DCIM/changed.jpg", 10),
            ("/sdcard/DCIM/gone.jpg", 10),
            ("/sdcard/../data/x", 5),
            ("/data/local/tmp/x", 5),
            ("/sdcard/it's $x.txt", 0),
        ]
        .map(|(p, n)| (p.to_string(), n, "ab".to_string(), PathBuf::new()))
        .into();
        let stat = "10 /sdcard/DCIM/a b.jpg\n11 /sdcard/DCIM/changed.jpg\n5 /sdcard/../data/x\n5 /data/local/tmp/x\n0 /sdcard/it's $x.txt\n";
        let found: Vec<String> = same_size(&wanted, stat)
            .into_iter()
            .map(|(p, ..)| p)
            .collect();
        assert_eq!(found, ["/sdcard/DCIM/a b.jpg", "/sdcard/it's $x.txt"]);
        assert!(!safe_to_delete("/sdcard/a\nb"));
        assert!(safe_to_delete("/storage/3A1F-0C2B/DCIM/x..y.jpg"));
    }

    #[test]
    fn deletes_only_files_with_the_backups_checksum() {
        let wanted: Vec<OnPhone> = [
            ("/sdcard/same.jpg", "aa"),
            ("/sdcard/edited.jpg", "bb"),
            ("/sdcard/no sum.jpg", ""),
            ("/sdcard/back\\slash.jpg", "cc"),
            ("/sdcard/not listed.jpg", "dd"),
        ]
        .map(|(p, s)| (p.to_string(), 1, s.to_string(), PathBuf::new()))
        .into();
        // sha256sum escapes a name with a backslash and starts its line with one.
        let out = "aa  /sdcard/same.jpg\nff  /sdcard/edited.jpg\n  /sdcard/no sum.jpg\n\\cc  /sdcard/back\\\\slash.jpg\n";
        let found: Vec<String> = same_sum(&wanted, out)
            .into_iter()
            .map(|(p, ..)| p)
            .collect();
        assert_eq!(found, ["/sdcard/same.jpg"]);
    }

    /// Puts files with awkward names on a real phone or emulator, then deletes them as the
    /// Tools page does. Run with `PB_E2E_SERIAL=emulator-5554 cargo test e2e_free -- --ignored`.
    /// Touches only /sdcard/E2E/free.
    #[test]
    #[ignore]
    fn e2e_free_up_space() {
        let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
        let dir = std::env::temp_dir().join(format!("pb-free-{}", std::process::id()));
        let free = dir.join("files").join("E2E").join("free");
        fs::create_dir_all(free.join("sp ace dir")).unwrap();
        let names = [
            "it's $x.txt",
            "ünïcødé 日本.txt",
            " leading space.txt",
            "sp ace dir/x y.txt",
            "-dash.txt",
        ];
        for name in names {
            fs::write(
                free.join(name),
                "same
",
            )
            .unwrap();
        }
        phone::shell_each(&serial, "rm -rf", &["/sdcard/E2E/free"]);
        let pushed = phone::adb()
            .args(["-s", &serial, "push"])
            .arg(&free)
            .arg("/sdcard/E2E/")
            .output()
            .unwrap();
        assert!(pushed.status.success(), "{pushed:?}");
        // A backup copy of the same size but other contents: that phone file must stay.
        fs::write(free.join("-dash.txt"), "SAME\n").unwrap();
        let chosen: std::collections::HashSet<PathBuf> = restore::backup_files(&dir, None)
            .unwrap()
            .into_iter()
            .map(|(p, ..)| p)
            .collect();
        let all: Vec<PathBuf> = chosen.iter().cloned().collect();
        backup::update_sums(&dir, &[], &all, &|_| {}).unwrap();
        let wanted = chosen_on_phone(&dir, &chosen).unwrap();
        let (matched, left) = match_on_phone(&serial, &wanted).unwrap();
        assert_eq!((matched.len(), left), (4, 1), "{matched:?}");
        let msg = delete_from_phone(&serial, &matched).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert!(msg.starts_with("Deleted 4 files"), "{msg}");
        let on_phone = phone::shell_each(&serial, "find", &["/sdcard/E2E/free", "-type", "f"]);
        phone::shell_each(&serial, "rm -rf", &["/sdcard/E2E/free"]);
        assert_eq!(on_phone.trim(), "/sdcard/E2E/free/-dash.txt");
    }
}
