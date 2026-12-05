//! Free up space: deleting files from the phone that are safely in the backup.
//!
//! A phone file is deleted only when its copy in the backup on this computer still holds the
//! recorded contents, and the phone file itself still has them at the moment of deleting: the
//! phone checks and deletes each file in one step, so a file edited in between is kept.

use super::OnPhone;
use crate::phone::Device;
use crate::words::{files, size};
use crate::{backup, job, phone, restore, store};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Longest shell line sent to the phone: Android 6 and older refuse lines over 4 KB.
const LINE: usize = 3000;

/// Phone paths, backup sizes and backup checksums of the chosen files of a backup. Err when
/// the backup's checksums cannot be read: without them no file could be checked against the
/// phone's copy, and all would stay there for no reason the user could see.
pub fn chosen_on_phone(folder: &Path, chosen: &HashSet<PathBuf>) -> Result<Vec<OnPhone>, String> {
    let sums = backup::load_sums(folder).map_err(|e| format!("Cannot read {e}"))?;
    let jobs: Vec<_> = restore::saved_files(folder, None)?
        .0
        .into_iter()
        .filter(|j| chosen.contains(&j.local))
        .collect();
    // The phone holds the file itself, so a sealed copy is opened and hashed again.
    let sums = job::par_map(
        &jobs,
        |j| {
            if store::is_sealed(&j.local) {
                store::plain_sha256(&j.local).map_or_else(|_| String::new(), |h| hex(&h))
            } else {
                sums.get(&backup::rel(folder, &j.local))
                    .cloned()
                    .unwrap_or_default()
            }
        },
        &mut |_| {},
    );
    Ok(jobs
        .into_iter()
        .zip(sums)
        .map(|(j, sum)| (j.remote, j.size, sum, j.local))
        .collect())
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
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
        .filter(|(p, _, sum, _)| {
            !sum.is_empty()
                && on_phone
                    .get(p.as_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case(sum))
        })
        .cloned()
        .collect()
}

/// True when the backup's copy on this computer is a real file (no link or junction on the
/// way) that still holds the recorded size and SHA-256.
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
    store::plain_sha256(path).is_ok_and(|digest| hex(&digest).eq_ignore_ascii_case(sum))
}

/// Only files in shared storage or an SD card, never a path that climbs out with `..`, and
/// never one with a line break, which would split the phone's answers.
fn safe_to_delete(path: &str) -> bool {
    (path.starts_with("/sdcard/") || path.starts_with("/storage/"))
        && !path.split('/').any(|p| p == "..")
        && !path.contains(['\n', '\r'])
}

/// The wanted files whose backup copy on this computer still matches, checked a few at a time.
fn local_copies_match(wanted: Vec<OnPhone>) -> Vec<OnPhone> {
    let good = job::par_map(&wanted, local_copy_matches, &mut |_| {});
    wanted
        .into_iter()
        .zip(good)
        .filter_map(|(f, good)| good.then_some(f))
        .collect()
}

/// `<cmd> 'path' 'path'...` lines, as few as fit in [`LINE`] bytes each.
fn command_lines(cmd: &str, paths: &[&str]) -> Vec<String> {
    let words: Vec<String> = paths.iter().map(|p| phone::sh_quote(p)).collect();
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in words {
        if !line.is_empty() && line.len() + word.len() + 1 > LINE {
            lines.push(std::mem::take(&mut line));
        }
        if line.is_empty() {
            line = cmd.to_string();
        }
        line.push(' ');
        line += &word;
    }
    lines.extend((!line.is_empty()).then_some(line));
    lines
}

/// Runs one shell line on the phone, to the end even after Stop: a delete that was started
/// must report what it did. None when it did not run.
fn run(phone: &dyn Device, line: &str) -> Option<String> {
    phone.shell_to_end(line).ok()
}

/// What the phone printed for `<cmd> 'path'...` over all paths. A batch that did not run
/// adds nothing, so its files simply do not match.
fn each(phone: &dyn Device, cmd: &str, paths: &[&str]) -> String {
    command_lines(cmd, paths)
        .iter()
        .filter_map(|line| run(phone, line))
        .collect()
}

/// Of the wanted files, those the phone has with exactly the backup's contents (same size,
/// then same SHA-256) and whose backup copy on this computer still matches, and how many
/// of the wanted files are not.
pub fn match_on_phone(
    phone: &dyn Device,
    wanted: &[OnPhone],
) -> Result<(Vec<OnPhone>, usize), String> {
    if !phone.connected() {
        return Err("The phone was disconnected. Plug it back in and try again.".into());
    }
    let paths: Vec<&str> = wanted
        .iter()
        .map(|(p, ..)| p.as_str())
        .filter(|p| safe_to_delete(p))
        .collect();
    let sized = same_size(wanted, &each(phone, "stat -c '%s %n'", &paths));
    let paths: Vec<&str> = sized.iter().map(|(p, ..)| p.as_str()).collect();
    let found = local_copies_match(same_sum(&sized, &each(phone, "sha256sum", &paths)));
    let left = wanted.len() - found.len();
    Ok((found, left))
}

/// The shell step that deletes file number `i` at `path` only if the phone's copy still has
/// the SHA-256 `sum`, and then says so with `DEL:<i>`.
fn delete_step(i: usize, path: &str, sum: &str) -> String {
    let p = phone::sh_quote(path);
    let sum = sum.to_ascii_lowercase();
    format!(
        "[ \"$(sha256sum < {p} | cut -d' ' -f1)\" = '{sum}' ] && rm -f {p} && [ ! -e {p} ] && echo DEL:{i}"
    )
}

/// The numbers of the files the phone said it deleted. Anything else it printed is ignored.
fn deleted(out: &str, count: usize) -> HashSet<usize> {
    out.lines()
        .filter_map(|l| l.trim().strip_prefix("DEL:")?.parse().ok())
        .filter(|&i| i < count)
        .collect()
}

/// Deletes the confirmed files from the phone. Each file's backup copy is checked again
/// first; then the phone checks each file's contents and deletes it in one step, so a file
/// that changed since it was chosen stays. Only files the phone says it deleted count.
pub fn delete_from_phone(phone: &dyn Device, confirmed: &[OnPhone]) -> Result<String, String> {
    if !phone.connected() {
        return Err("The phone was disconnected. Plug it back in and try again.".into());
    }
    let safe: Vec<OnPhone> = confirmed
        .iter()
        .filter(|(p, ..)| safe_to_delete(p))
        .cloned()
        .collect();
    let checked = local_copies_match(safe);
    let steps: Vec<String> = checked
        .iter()
        .enumerate()
        .map(|(i, (path, _, sum, _))| delete_step(i, path, sum))
        .collect();
    let mut out = String::new();
    let mut line = String::new();
    for step in steps {
        if !line.is_empty() && line.len() + step.len() + 2 > LINE {
            out += &run(phone, &line).unwrap_or_default();
            line.clear();
        }
        if !line.is_empty() {
            line += "; ";
        }
        line += &step;
    }
    if !line.is_empty() {
        out += &run(phone, &line).unwrap_or_default();
    }
    let gone = deleted(&out, checked.len());
    // A phone unplugged midway answers nothing; files may be gone that it did not report.
    if !phone.connected() {
        return Err("The phone was disconnected while deleting. Plug it back in and choose the files again to see which are left.".into());
    }
    if !gone.is_empty() {
        run(
            phone,
            "content call --uri content://media --method scan_volume --arg external_primary",
        );
    }
    let bytes: u64 = gone.iter().map(|&i| checked[i].1).sum();
    let mut msg = format!(
        "Deleted {} from the phone, freeing {}.",
        files(gone.len()),
        size(bytes)
    );
    let backup_changed = confirmed.len() - checked.len();
    if backup_changed > 0 {
        let (its, copy) = if backup_changed == 1 {
            ("its", "copy")
        } else {
            ("their", "copies")
        };
        msg += &format!(
            " {} stayed on the phone because {its} {copy} in the backup changed or could not be read.",
            files(backup_changed)
        );
    }
    let phone_kept = checked.len() - gone.len();
    if phone_kept > 0 {
        let it = if phone_kept == 1 { "it" } else { "they" };
        msg += &format!(
            " {} stayed on the phone because {it} changed there or could not be deleted.",
            files(phone_kept)
        );
    }
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A backup file holding `body` and its OnPhone entry for phone path `phone`.
    fn saved(dir: &Path, phone: &str, body: &str) -> OnPhone {
        let local = dir.join(phone.trim_start_matches('/').replace('/', "_"));
        fs::write(&local, body).unwrap();
        let sum = hex(&backup::sha256_bytes(&local).unwrap());
        (phone.to_string(), body.len() as u64, sum, local)
    }

    /// A temporary folder with no link on its path, so the link check passes on every system.
    fn real_dir() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        (dir, real)
    }

    #[test]
    fn unreadable_checksums_are_an_error_not_files_without_sums() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("files/a.jpg");
        fs::create_dir_all(photo.parent().unwrap()).unwrap();
        fs::write(&photo, "abc").unwrap();
        fs::write(dir.path().join(backup::CHECKSUMS), [0xff, b'\n']).unwrap();

        let r = chosen_on_phone(dir.path(), &HashSet::from([photo]));

        let e = r.unwrap_err();
        assert!(
            e.starts_with("Cannot read") && e.contains(backup::CHECKSUMS),
            "{e}"
        );
    }

    /// A phone that only runs shell lines: `run` answers each one, and `there` says whether
    /// the phone is still plugged in.
    struct ShellOnly<R, T> {
        run: R,
        there: T,
    }

    impl<R, T> Device for ShellOnly<R, T>
    where
        R: Fn(&str) -> Option<String> + Send + Sync,
        T: Fn() -> bool + Send + Sync,
    {
        fn serial(&self) -> &str {
            "test"
        }
        fn id(&self) -> String {
            "test".into()
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            (self.run)(line).ok_or_else(|| "did not run".into())
        }
        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            self.shell(line)
        }
        fn pull(&self, _: &[&str], _: &Path) {}
        fn push(&self, _: &[PathBuf], _: &str) -> Result<(), String> {
            Err("not in this test".into())
        }
        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Err("not in this test".into())
        }
        fn connected(&self) -> bool {
            (self.there)()
        }
    }

    /// A phone that answers nothing, as one does when adb fails without unplugging.
    fn silent() -> impl Device {
        ShellOnly {
            run: |_: &str| None,
            there: || true,
        }
    }

    #[test]
    fn refuses_missing_or_corrupted_local_copy() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/a", "abc");
        assert!(local_copy_matches(&file));
        fs::write(&file.3, b"xyz").unwrap();
        assert!(!local_copy_matches(&file));
        fs::write(&file.3, b"abcd").unwrap();
        assert!(!local_copy_matches(&file));
        fs::remove_file(&file.3).unwrap();
        assert!(!local_copy_matches(&file));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_local_copy_reached_through_a_link() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/a", "abc");
        let link = dir.join("link");
        std::os::unix::fs::symlink(&file.3, &link).unwrap();
        assert!(!local_copy_matches(&(file.0, file.1, file.2, link)));
    }

    #[test]
    fn checks_a_sealed_copy_by_the_file_inside() {
        let (_dir, root) = real_dir();
        fs::create_dir_all(root.join("files")).unwrap();
        crate::password::set_password(&root, "pw", crate::password::Scope::All).unwrap();
        let at = store::write_file(&root, &root.join("files/a.jpg"), b"photo").unwrap();
        let sum = hex(&store::plain_sha256(&at).unwrap());
        assert!(local_copy_matches(&("/sdcard/a.jpg".into(), 5, sum, at)));
        crate::password::forget(&root);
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

    #[test]
    fn the_delete_step_quotes_awkward_names() {
        let step = delete_step(3, "/sdcard/it's $x.txt", "AB");
        assert_eq!(
            step,
            "[ \"$(sha256sum < '/sdcard/it'\\''s $x.txt' | cut -d' ' -f1)\" = 'ab' ] && rm -f '/sdcard/it'\\''s $x.txt' && [ ! -e '/sdcard/it'\\''s $x.txt' ] && echo DEL:3"
        );
    }

    #[test]
    fn only_files_the_phone_reports_count_as_deleted() {
        let out = "DEL:0\nDEL:2\nsha256sum: x: No such file\nDEL:9\nDEL:x\n  DEL:1  \n";
        assert_eq!(deleted(out, 3), HashSet::from([0, 1, 2]));
        assert!(deleted("", 3).is_empty());
    }

    #[test]
    fn long_lists_go_in_lines_the_phone_accepts() {
        let long = format!("/sdcard/{}", "x".repeat(1000));
        let paths = vec![long.as_str(); 7];
        let lines = command_lines("stat", &paths);
        assert!(lines.len() > 1);
        assert!(
            lines
                .iter()
                .all(|l| l.len() <= LINE && l.starts_with("stat '"))
        );
        assert_eq!(
            lines.iter().map(|l| l.matches(" '").count()).sum::<usize>(),
            7
        );
        assert!(command_lines("stat", &[]).is_empty());
    }

    #[test]
    fn a_phone_that_does_not_answer_deletes_nothing() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/a.jpg", "photo");

        let msg = delete_from_phone(&silent(), &[file]).unwrap();

        assert!(msg.starts_with("Deleted 0 files"), "{msg}");
        assert!(msg.contains("1 file stayed on the phone"), "{msg}");
    }

    /// A phone that is there when the delete starts and gone once it has run.
    fn unplugged_midway() -> impl Device {
        let plugged = std::sync::atomic::AtomicBool::new(true);
        ShellOnly {
            run: |_: &str| None,
            there: move || plugged.swap(false, std::sync::atomic::Ordering::Relaxed),
        }
    }

    #[test]
    fn a_phone_unplugged_while_deleting_is_an_error() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/a.jpg", "photo");

        let e = delete_from_phone(&unplugged_midway(), &[file]).unwrap_err();

        assert!(
            e.starts_with("The phone was disconnected while deleting."),
            "{e}"
        );
    }

    #[test]
    fn a_changed_backup_copy_keeps_the_phone_file() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/a.jpg", "photo");
        fs::write(&file.3, "PHOTO").unwrap();

        let msg = delete_from_phone(&silent(), &[file]).unwrap();

        assert!(
            msg.contains("1 file stayed on the phone because its copy in the backup changed"),
            "{msg}"
        );
    }

    /// Runs the phone's shell lines on this computer, with `/sdcard/` in a temporary folder.
    #[cfg(unix)]
    mod on_this_computer {
        use super::*;

        /// A phone whose `/sdcard` is the folder `sdcard` on this computer.
        fn local_phone(sdcard: &str) -> impl Device {
            let sdcard = sdcard.to_string();
            ShellOnly {
                run: move |line: &str| {
                    let line = line.replace("'/sdcard/", &format!("'{sdcard}/"));
                    let out = std::process::Command::new("sh")
                        .arg("-c")
                        .arg(&line)
                        .output()
                        .ok()?;
                    Some(String::from_utf8_lossy(&out.stdout).replace(&sdcard, "/sdcard"))
                },
                there: || true,
            }
        }

        /// A phone folder and a backup folder, with `names` on both holding the same text.
        fn phone_and_backup(names: &[&str]) -> (tempfile::TempDir, String, Vec<OnPhone>) {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let (sdcard, backup) = (root.join("sdcard"), root.join("backup"));
            fs::create_dir_all(&sdcard).unwrap();
            fs::create_dir_all(&backup).unwrap();
            let files = names
                .iter()
                .map(|name| {
                    fs::write(sdcard.join(name), "same\n").unwrap();
                    saved(&backup, &format!("/sdcard/{name}"), "same\n")
                })
                .collect();
            (dir, sdcard.to_string_lossy().into_owned(), files)
        }

        #[test]
        fn matches_files_with_the_same_contents() {
            let (_dir, sdcard, wanted) = phone_and_backup(&["a.jpg", "it's $x.txt", "b.jpg"]);
            fs::write(Path::new(&sdcard).join("b.jpg"), "SAME\n").unwrap();

            let (found, left) = match_on_phone(&local_phone(&sdcard), &wanted).unwrap();

            let found: Vec<&str> = found.iter().map(|f| f.0.as_str()).collect();
            assert_eq!(found, ["/sdcard/a.jpg", "/sdcard/it's $x.txt"]);
            assert_eq!(left, 1);
        }

        #[test]
        fn deletes_files_that_still_match() {
            let (_dir, sdcard, wanted) = phone_and_backup(&["a.jpg", "it's $x.txt"]);

            let msg = delete_from_phone(&local_phone(&sdcard), &wanted).unwrap();

            assert!(msg.starts_with("Deleted 2 files from the phone"), "{msg}");
            assert_eq!(fs::read_dir(&sdcard).unwrap().count(), 0);
        }

        #[test]
        fn a_file_edited_after_it_was_checked_stays() {
            let (_dir, sdcard, wanted) = phone_and_backup(&["a.jpg", "edited.jpg"]);
            let phone = local_phone(&sdcard);
            let (matched, _) = match_on_phone(&phone, &wanted).unwrap();
            assert_eq!(matched.len(), 2);
            // Edited in place on the phone between the check and the delete.
            fs::write(Path::new(&sdcard).join("edited.jpg"), "new!\n").unwrap();

            let msg = delete_from_phone(&phone, &matched).unwrap();

            assert!(msg.starts_with("Deleted 1 file from the phone"), "{msg}");
            assert!(msg.contains("1 file stayed on the phone because it changed there"));
            let left = fs::read_to_string(Path::new(&sdcard).join("edited.jpg")).unwrap();
            assert_eq!(left, "new!\n");
        }
    }

    /// Needs a real phone or emulator: set PB_E2E_SERIAL (e.g. emulator-5554) and run
    /// `cargo phone`. Touches only /sdcard/E2E/free.
    mod on_phone {
        use super::*;

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn frees_space_without_deleting_changed_files() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            let dir = tempfile::tempdir().unwrap();
            let free = dir.path().join("files").join("E2E").join("free");
            fs::create_dir_all(free.join("sp ace dir")).unwrap();
            let names = [
                "it's $x.txt",
                "ünïcødé 日本.txt",
                " leading space.txt",
                "sp ace dir/x y.txt",
                "-dash.txt",
                "edited.txt",
            ];
            for name in names {
                fs::write(free.join(name), "same\n").unwrap();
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
            let chosen: HashSet<PathBuf> = restore::backup_files(dir.path(), None)
                .unwrap()
                .into_iter()
                .map(|(p, ..)| p)
                .collect();
            let all: Vec<PathBuf> = chosen.iter().cloned().collect();
            backup::update_sums(dir.path(), &[], &all, &|_| {}).unwrap();
            let wanted = chosen_on_phone(dir.path(), &chosen).unwrap();
            let device = phone::AdbDevice::new(&serial);
            let (matched, left) = match_on_phone(&device, &wanted).unwrap();
            assert_eq!((matched.len(), left), (5, 1), "{matched:?}");
            // Changed on the phone after the check: it must stay.
            phone::shell(&serial, "echo more >> /sdcard/E2E/free/edited.txt");

            let msg = delete_from_phone(&device, &matched).unwrap();

            assert!(msg.starts_with("Deleted 4 files"), "{msg}");
            let on_phone = phone::shell_each(&serial, "find", &["/sdcard/E2E/free", "-type", "f"]);
            phone::shell_each(&serial, "rm -rf", &["/sdcard/E2E/free"]);
            let mut left: Vec<&str> = on_phone.lines().map(str::trim).collect();
            left.sort();
            assert_eq!(
                left,
                ["/sdcard/E2E/free/-dash.txt", "/sdcard/E2E/free/edited.txt"]
            );
        }
    }
}
