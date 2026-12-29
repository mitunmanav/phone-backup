//! Free up space: deleting files from the phone that are safely in the backup.
//!
//! A phone file is deleted only when its copy in the backup on this computer still holds the
//! recorded contents, and the phone file itself still has them at the moment of deleting: the
//! phone moves each file aside to a private name, checks that very file and deletes it, all in
//! one step. A file edited in between is put back, and one another app saves at its name in
//! that moment is never the one deleted.

use super::OnPhone;
use crate::password::hex;
use crate::phone::{Device, step_lines};
use crate::words::{files, size};
use crate::{backup, disk, job, phone, restore, store};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Phone paths, backup sizes and backup checksums of the chosen files of a backup. Err when
/// the backup's checksums cannot be read: without them no file could be checked against the
/// phone's copy, and all would stay there for no reason the user could see.
pub fn chosen_on_phone(folder: &Path, chosen: &HashSet<PathBuf>) -> Result<Vec<OnPhone>, String> {
    let sums = backup::load_sums(folder).map_err(|e| format!("Cannot read {e}"))?;
    // Every copy of a phone file, as the picker lists them: the older of two can be the one the
    // phone holds.
    let listing = restore::backup_listing(folder, None)?;
    let jobs: Vec<_> = listing
        .files
        .into_iter()
        .zip(listing.remotes)
        .filter(|((local, ..), _)| chosen.contains(local))
        .map(|((local, size, _), remote)| (local, size, remote))
        .collect();
    // The phone holds the file itself, so a sealed copy is opened and hashed, in the same read
    // that checks it is the copy the list names.
    let sums = job::par_map(
        &jobs,
        |(local, ..)| {
            let listed = sums.get(backup::rel(folder, local).as_str());
            store::own_sum(local, listed.map(String::as_str)).unwrap_or_default()
        },
        &mut |_| {},
    );
    Ok(jobs
        .into_iter()
        .zip(sums)
        .map(|((local, size, remote), sum)| (remote, size, sum, local))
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
        .filter(|(p, _, sum, _)| {
            !sum.is_empty()
                && on_phone
                    .get(p.as_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case(sum))
        })
        .cloned()
        .collect()
}

/// True when the backup's copy on this computer is a real file inside the backup at `root` (no
/// link or junction on the way below it) that still holds the recorded size and SHA-256.
fn local_copy_matches(root: &Path, file: &OnPhone) -> bool {
    local_copy_in_place(root, file)
        && store::plain_sha256(&file.3)
            .is_ok_and(|digest| hex(&digest).eq_ignore_ascii_case(&file.2))
}

/// [`local_copy_matches`] without reading the copy: a real file inside the backup, of the
/// recorded size, with a sum to check it by.
fn local_copy_in_place(root: &Path, file: &OnPhone) -> bool {
    let (_, size, sum, path) = file;
    if sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    // The phone file is deleted on the strength of this copy, so a link inside the backup is
    // refused. The folders above the backup are the user's choice, as for every other job.
    if !disk::no_link_below(root, path) {
        return false;
    }
    // A copy sealed with the backup's password is checked by the file inside it.
    fs::metadata(path).is_ok_and(|m| m.is_file() && store::plain_size(path, m.len()) == Some(*size))
}

/// Only files in shared storage or an SD card, never a path that climbs out with `..`, and
/// never one with a line break, which would split the phone's answers.
fn safe_to_delete(path: &str) -> bool {
    (path.starts_with("/sdcard/") || path.starts_with("/storage/"))
        && !path.split('/').any(|p| p == "..")
        && !path.contains(['\n', '\r'])
}

/// The wanted files whose backup copy on this computer still matches, checked a few at a time.
/// A sealed copy is not read again: [`chosen_on_phone`] made its sum in the read that checked
/// it against the list, moments ago, and the delete reads it once more anyway.
fn local_copies_match(root: &Path, wanted: Vec<OnPhone>) -> Vec<OnPhone> {
    let good = copies_match(root, &wanted.iter().collect::<Vec<_>>(), false);
    wanted
        .into_iter()
        .zip(good)
        .filter_map(|(f, good)| good.then_some(f))
        .collect()
}

/// For each of `files`, whether its backup copy on this computer still matches, checked a few
/// at a time. Sealed copies are read again only when `read_sealed`.
fn copies_match(root: &Path, files: &[&OnPhone], read_sealed: bool) -> Vec<bool> {
    let check = |f: &&OnPhone| match (read_sealed, store::StoredFile::at(&f.3)) {
        (false, store::StoredFile::Sealed(_)) => local_copy_in_place(root, f),
        _ => local_copy_matches(root, f),
    };
    job::par_map(files, check, &mut |_| {})
}

/// Runs one shell line on the phone, to the end even after Stop: a delete that was started
/// must report what it did. None when it did not run.
fn run(phone: &dyn Device, line: &str) -> Option<String> {
    phone.shell_to_end(line).ok()
}

/// Why nothing is deleted from a phone that cannot make checksums: a file there could only be
/// matched by its size, which is not proof enough to delete it.
pub const NO_CHECKSUMS: &str = "This phone cannot make checksums (older Android versions cannot), so it cannot be checked that its files match the backup. Nothing was deleted.";

/// Why the check ended early: Stop was pressed before anything was deleted.
pub const CHECK_STOPPED: &str = "You stopped the check. Nothing was deleted.";

/// Of the wanted files, those the phone has with exactly the backup's contents (same size,
/// then same SHA-256) and whose backup copy on this computer still matches, and how many
/// of the wanted files are not.
pub fn match_on_phone(
    phone: &dyn Device,
    root: &Path,
    wanted: &[OnPhone],
) -> Result<(Vec<OnPhone>, usize), String> {
    if !phone.connected() {
        return Err("The phone was disconnected. Plug it back in and try again.".into());
    }
    if !phone.can_hash() {
        return Err(NO_CHECKSUMS.into());
    }
    let paths: Vec<&str> = wanted
        .iter()
        .map(|(p, ..)| p.as_str())
        .filter(|p| safe_to_delete(p))
        .collect();
    // A batch that did not run adds nothing, so its files simply do not match.
    let each = |cmd, paths: &[&str]| phone::each(cmd, paths, |line| run(phone, line));
    let sized = same_size(wanted, &each("stat -c '%s %n'", &paths));
    if job::stopped() {
        return Err(CHECK_STOPPED.into());
    }
    let paths: Vec<&str> = sized.iter().map(|(p, ..)| p.as_str()).collect();
    // Hashing a batch of big videos can take the phone far longer than a minute.
    let summed = same_sum(&sized, &phone.hash_each(&paths).out);
    if job::stopped() {
        return Err(CHECK_STOPPED.into());
    }
    let found = local_copies_match(root, summed);
    // Two good copies stand for one file on the phone; only now that both were checked is the
    // second dropped.
    let mut seen = HashSet::new();
    let found: Vec<OnPhone> = found
        .into_iter()
        .filter(|file| seen.insert(file.0.clone()))
        .collect();
    let phone_files: HashSet<&str> = wanted.iter().map(|(path, ..)| path.as_str()).collect();
    let left = phone_files.len().saturating_sub(found.len());
    Ok((found, left))
}

/// The private name file number `i` at `path` is moved to while it is checked and deleted: a
/// staging name in its own folder, so the move is a rename.
fn aside(run: &str, i: usize, path: &str) -> String {
    let dir = path.rsplit_once('/').map_or("", |d| d.0);
    format!("{dir}/.phone-backup-del-{run}-{i}.part")
}

/// The shell step for file number `i` at `path`: it moves the file aside to `aside` only when
/// no file or link already has that name, hashes that very file and deletes it only when its
/// SHA-256 is still `sum`, saying `DEL:<i>`. A file that changed goes back to `path`; if a file
/// or link took `path` meanwhile, the old one stays under the private name and the step says
/// `KEPT:<i>`.
fn delete_step(i: usize, path: &str, aside: &str, sum: &str) -> String {
    let (p, q) = (phone::sh_quote(path), phone::sh_quote(aside));
    let sum = sum.to_ascii_lowercase();
    format!(
        "[ ! -e {q} ] && [ ! -L {q} ] && mv {p} {q} && {{ [ \"$(sha256sum < {q} | cut -d' ' -f1)\" = '{sum}' ] && rm -f {q} && [ ! -e {q} ] && echo DEL:{i} || {{ [ -e {p} ] || [ -L {p} ] && echo KEPT:{i} || mv {q} {p}; }}; }}"
    )
}

/// A name for one run of deletes, different on every call even within the same second.
fn delete_run_id() -> String {
    let mut random = [0u8; 8];
    if getrandom::fill(&mut random).is_ok() {
        return format!("{}-{}", std::process::id(), hex(&random));
    }
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{:x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// The numbers of the files the phone said it deleted, and of those it kept under their
/// private name, in one reply for the files numbered `indices`. Anything else it printed is
/// ignored, and so is a last line the phone was cut off midway through.
fn deleted_in(reply: &str, indices: &[usize]) -> (HashSet<usize>, HashSet<usize>) {
    let complete = if reply.ends_with('\n') {
        reply
    } else {
        reply.rsplit_once('\n').map_or("", |(before, _)| before)
    };
    let said = |tag: &str| -> HashSet<usize> {
        complete
            .lines()
            .filter_map(|l| l.trim().strip_prefix(tag)?.parse().ok())
            .filter(|i| indices.contains(i))
            .collect()
    };
    (said("DEL:"), said("KEPT:"))
}

/// The end line of each delete line.
const DELETED: &str = "phone-backup-deleted";

/// Deletes the confirmed files from the phone. Each file's backup copy is checked again
/// first; then the phone checks each file's contents and deletes it in one step, so a file
/// that changed since it was chosen stays. Only files the phone says it deleted count. Stop
/// ends it between shell lines: a line that started runs to its end, and the result says what
/// was deleted and how many were left.
pub fn delete_from_phone(
    phone: &dyn Device,
    root: &Path,
    confirmed: &[OnPhone],
) -> Result<String, String> {
    delete_from_phone_with(phone, root, confirmed, &|| {})
}

/// [`delete_from_phone`], calling `just_before` right before each line of phone deletes is
/// looked at a last time and sent.
fn delete_from_phone_with(
    phone: &dyn Device,
    root: &Path,
    confirmed: &[OnPhone],
    just_before: &dyn Fn(),
) -> Result<String, String> {
    if !phone.connected() {
        return Err("The phone was disconnected. Plug it back in and try again.".into());
    }
    let safe: Vec<OnPhone> = confirmed
        .iter()
        .filter(|(p, ..)| safe_to_delete(p))
        .cloned()
        .collect();
    let id = delete_run_id();
    let asides: Vec<String> = safe
        .iter()
        .enumerate()
        .map(|(i, (path, ..))| aside(&id, i, path))
        .collect();
    let steps: Vec<String> = safe
        .iter()
        .zip(&asides)
        .enumerate()
        .map(|(i, ((path, _, sum, _), q))| delete_step(i, path, q, sum))
        .collect();
    // The files whose step was sent, those whose copy in the backup did not match, and those
    // never reached.
    let (mut sent, mut unmatched, mut not_reached) = (Vec::new(), 0, 0);
    let (mut gone, mut kept) = (HashSet::new(), HashSet::new());
    // Files in a delete line whose reply did not end with the end marker, so their fate is unknown.
    let mut unanswered = HashSet::new();
    // Whether the backup's drive has written out everything it kept in memory.
    #[cfg(target_os = "linux")]
    let mut flushed = false;
    // One line's files at a time: a long list never keeps thousands of files open at once.
    for (range, _) in step_lines(&steps, DELETED) {
        if job::stopped() || !phone.connected() {
            not_reached += range.len();
            continue;
        }
        // Each copy on this computer is held, so it cannot change or go between the check and
        // the end of the phone step: it is the only copy once the phone's is deleted.
        let held: Vec<(usize, fs::File)> = range
            .clone()
            .filter(|&i| disk::no_link_below(root, &safe[i].3))
            .filter_map(|i| disk::hold(&safe[i].3).ok().map(|h| (i, h)))
            .collect();
        // Linux cannot keep another program from changing a held copy: what each was when it
        // was held is noted, to look at again right before the phone deletes.
        #[cfg(target_os = "linux")]
        let seen: HashMap<usize, super::Seen> = held
            .iter()
            .filter_map(|(i, h)| Some((*i, super::Seen::of(h)?)))
            .collect();
        let tried: Vec<&OnPhone> = held.iter().map(|(i, _)| &safe[*i]).collect();
        let good: Vec<usize> = held
            .iter()
            .zip(copies_match(root, &tried, true))
            .filter_map(|((i, _), good)| good.then_some(*i))
            .collect();
        // Linux keeps writes to a USB drive in memory for a while: before the first phone file
        // goes, the drive writes the backup out, so the copy left is never one only in memory.
        #[cfg(target_os = "linux")]
        if !good.is_empty() && !flushed {
            if let Err(e) = disk::flush_drive(root) {
                return Err(format!(
                    "Nothing was deleted from the phone: the drive the backup is on could not finish saving it ({e}). Check that the drive is still plugged in, then try again."
                ));
            }
            flushed = true;
        }
        just_before();
        // Each copy is still the very file checked, of the same size and time, or its phone
        // file stays.
        #[cfg(target_os = "linux")]
        let good: Vec<usize> = good
            .into_iter()
            .filter(|i| seen.get(i).is_some_and(|was| was.still_at(&safe[*i].3)))
            .collect();
        unmatched += range.len() - good.len();
        let these: Vec<String> = good.iter().map(|&i| steps[i].clone()).collect();
        for (sub, line) in step_lines(&these, DELETED) {
            // A cable pulled mid-line must not stop a file half way, moved aside and not back.
            // Each step hashes its file again, so a line of big videos can take the phone
            // minutes: it runs as long as the phone answers, and is never cut off with files
            // deleted unsaid.
            let reply = phone
                .shell_through(&format!("trap '' HUP PIPE; {line}"))
                .unwrap_or_default();
            let ended = reply
                .lines()
                .last()
                .is_some_and(|l| l.trim_end_matches('\r') == DELETED);
            let batch = &good[sub];
            if !ended {
                unanswered.extend(batch.iter().copied());
            }
            let (deleted, left) = deleted_in(&reply, batch);
            gone.extend(deleted);
            kept.extend(left);
        }
        sent.extend(good);
        drop(held);
    }
    let cut_short = unanswered
        .iter()
        .filter(|&&i| !gone.contains(&i) && !kept.contains(&i))
        .count();
    // A phone unplugged midway answers nothing; files may be gone that it did not report.
    if !phone.connected() {
        return Err("The phone was disconnected while deleting. Plug it back in and choose the files again to see which are left.".into());
    }
    // The gallery forgets deleted files only once their storage, the phone's own or an SD card,
    // is scanned again.
    let storages: BTreeSet<String> = gone
        .iter()
        .map(|&i| restore::storage_of(&safe[i].0))
        .collect();
    let rescanned = restore::rescan(phone, &storages);
    let bytes = gone
        .iter()
        .map(|&i| safe[i].1)
        .sum::<crate::disk::Bytes>()
        .0;
    let mut msg = format!(
        "Deleted {} from the phone, freeing {}.",
        files(gone.len()),
        size(bytes)
    );
    if not_reached > 0 {
        let it = if not_reached == 1 { "it" } else { "they" };
        msg = format!(
            "You stopped deleting. {msg} {} stayed on the phone because {it} had not been reached.",
            files(not_reached)
        );
    }
    let backup_changed = confirmed.len() - safe.len() + unmatched;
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
    if !kept.is_empty() {
        let mut names: Vec<&str> = kept.iter().map(|&i| asides[i].as_str()).collect();
        names.sort();
        let (it, its) = if kept.len() == 1 {
            ("it", "its")
        } else {
            ("they", "their")
        };
        msg += &format!(
            " {} changed and another file took {its} place while being deleted, so {it} stayed on the phone under another name, for example {}.",
            files(kept.len()),
            names[0]
        );
    }
    let phone_kept = sent
        .len()
        .saturating_sub(gone.len() + kept.len() + cut_short);
    if phone_kept > 0 {
        let it = if phone_kept == 1 { "it" } else { "they" };
        msg += &format!(
            " {} stayed on the phone because {it} changed there or could not be deleted.",
            files(phone_kept)
        );
    }
    if cut_short > 0 {
        let it = if cut_short == 1 { "it" } else { "they" };
        msg += &format!(
            " The phone's answer was cut short for {}, so {it} may already have been deleted from the phone. Check the phone again to see what is left.",
            files(cut_short)
        );
    }
    if !gone.is_empty() && !rescanned {
        msg += " Restart the phone so the Gallery stops showing the deleted files.";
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

    /// The picker lists both copies; each is checked here, and equal ones count as one file.
    #[test]
    fn each_ticked_copy_of_one_phone_file_is_compared() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (one, two) = (root.join("files/a_b.jpg"), root.join("files/a_b (2).jpg"));
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(
            root.join("renamed.txt"),
            "files/a_b.jpg\t/sdcard/a:b.jpg\nfiles/a_b (2).jpg\t/sdcard/a:b.jpg\n",
        )
        .unwrap();
        for second in ["newer", "photo"] {
            fs::write(&one, "photo").unwrap();
            fs::write(&two, second).unwrap();
            let both = [one.clone(), two.clone()];
            backup::update_sums(root, &both, &both, &|_| {}).unwrap();

            for only in [&one, &two] {
                let found = chosen_on_phone(root, &HashSet::from([only.clone()])).unwrap();
                assert_eq!(found.len(), 1);
                assert_eq!((&found[0].0[..], &found[0].3), ("/sdcard/a:b.jpg", only));
            }
            let found = chosen_on_phone(root, &HashSet::from([one.clone(), two.clone()])).unwrap();
            assert_eq!(found.len(), 2);
        }
    }

    fn two_copies_of_one_phone_file() -> (tempfile::TempDir, PathBuf, PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (one, two) = (root.join("files/a_b.jpg"), root.join("files/a_b (2).jpg"));
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(
            root.join("renamed.txt"),
            "files/a_b.jpg\t/sdcard/a:b.jpg\nfiles/a_b (2).jpg\t/sdcard/a:b.jpg\n",
        )
        .unwrap();
        fs::write(&one, "photo").unwrap();
        fs::write(&two, "photo").unwrap();
        let both = [one.clone(), two.clone()];
        backup::update_sums(&root, &both, &both, &|_| {}).unwrap();
        let sum = backup::sha256(&one).unwrap();
        (dir, root, one, sum)
    }

    #[test]
    fn a_damaged_copy_does_not_hide_a_good_copy_with_the_same_sum() {
        let (_dir, root, good, sum) = two_copies_of_one_phone_file();
        let damaged = root.join("files/a_b (2).jpg");
        fs::write(&damaged, "broken").unwrap();
        let wanted =
            chosen_on_phone(&root, &HashSet::from([good.clone(), damaged.clone()])).unwrap();
        let phone = ShellOnly {
            run: move |line: &str| {
                Some(if line.contains("sha256sum /dev/null") {
                    format!(
                        "{}\n",
                        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                    )
                } else if line.starts_with("stat -c") {
                    "5 /sdcard/a:b.jpg\n".into()
                } else if line.starts_with("sha256sum") {
                    format!("{sum}  /sdcard/a:b.jpg\nphone-backup-done\n")
                } else {
                    String::new()
                })
            },
            there: || true,
        };

        let (found, left) = match_on_phone(&phone, &root, &wanted).unwrap();

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].3, good);
        assert_eq!(left, 0);
    }

    #[test]
    fn left_over_files_are_counted_by_phone_file_not_by_copy() {
        let (_dir, root, one, sum) = two_copies_of_one_phone_file();
        let two = root.join("files/a_b (2).jpg");
        fs::write(&one, "broken").unwrap();
        fs::write(&two, "broken").unwrap();
        let wanted = chosen_on_phone(&root, &HashSet::from([one, two])).unwrap();
        let phone = ShellOnly {
            run: move |line: &str| {
                Some(if line.contains("sha256sum /dev/null") {
                    format!(
                        "{}\n",
                        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                    )
                } else if line.starts_with("stat -c") {
                    "5 /sdcard/a:b.jpg\n".into()
                } else if line.starts_with("sha256sum") {
                    format!("{sum}  /sdcard/a:b.jpg\nphone-backup-done\n")
                } else {
                    String::new()
                })
            },
            there: || true,
        };
        let (found, left) = match_on_phone(&phone, &root, &wanted).unwrap();

        assert!(found.is_empty());
        assert_eq!(left, 1);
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
        assert!(local_copy_matches(&dir, &file));
        fs::write(&file.3, b"xyz").unwrap();
        assert!(!local_copy_matches(&dir, &file));
        fs::write(&file.3, b"abcd").unwrap();
        assert!(!local_copy_matches(&dir, &file));
        fs::remove_file(&file.3).unwrap();
        assert!(!local_copy_matches(&dir, &file));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_local_copy_reached_through_a_link() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/a", "abc");
        let link = dir.join("link");
        std::os::unix::fs::symlink(&file.3, &link).unwrap();
        assert!(!local_copy_matches(&dir, &(file.0, file.1, file.2, link)));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_local_copy_in_a_linked_folder() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/a", "abc");
        let linked = dir.join("linked");
        std::os::unix::fs::symlink(&dir, &linked).unwrap();
        let through = linked.join(file.3.file_name().unwrap());

        let matches = local_copy_matches(&dir, &(file.0, file.1, file.2, through));

        assert!(!matches);
    }

    #[test]
    fn checks_a_sealed_copy_by_the_file_inside() {
        let (_dir, root) = real_dir();
        fs::create_dir_all(root.join("files")).unwrap();
        crate::password::set_password(&root, "pw", crate::password::Scope::All).unwrap();
        let at = store::write_file(&root, &root.join("files/a.jpg"), b"photo").unwrap();
        let sum = hex(&store::plain_sha256(&at).unwrap());
        assert!(local_copy_matches(
            &root,
            &("/sdcard/a.jpg".into(), 5, sum, at)
        ));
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
    fn two_deletes_in_one_second_use_different_staging_names() {
        let (_dir, dir) = real_dir();
        let run_once = || {
            let file = saved(&dir, "/sdcard/a.jpg", "photo");
            let lines = std::sync::Mutex::new(Vec::new());
            let phone = ShellOnly {
                run: |line: &str| {
                    if line.contains("echo DEL:") {
                        lines.lock().unwrap().push(line.to_string());
                    }
                    Some(String::new())
                },
                there: || true,
            };
            delete_from_phone(&phone, &dir, &[file]).unwrap();
            let lines = lines.into_inner().unwrap();
            let line = lines.first().expect("a delete line was sent");
            let start = line.find(".phone-backup-del-").unwrap();
            let rest = &line[start..];
            let end = rest.find(".part").unwrap() + ".part".len();
            rest[..end].to_string()
        };

        let first = run_once();
        let second = run_once();

        assert_ne!(first, second);
    }

    #[test]
    fn the_delete_step_does_not_overwrite_an_existing_staging_file() {
        let path = "/sdcard/a.jpg";
        let aside = aside("9-1", 0, path);
        let step = delete_step(0, path, &aside, "AB");

        assert!(
            step.contains("[ ! -e '/sdcard/.phone-backup-del-9-1-0.part' ] && [ ! -L '/sdcard/.phone-backup-del-9-1-0.part' ] && mv '/sdcard/a.jpg'"),
            "{step}"
        );
        assert!(
            step.contains("[ -e '/sdcard/a.jpg' ] || [ -L '/sdcard/a.jpg' ] && echo KEPT:0 || mv '/sdcard/.phone-backup-del-9-1-0.part' '/sdcard/a.jpg'"),
            "{step}"
        );
    }

    #[test]
    fn the_delete_step_quotes_awkward_names() {
        let path = "/sdcard/it's $x.txt";

        let step = delete_step(3, path, &aside("9-1", 3, path), "AB");

        assert_eq!(
            step,
            "[ ! -e '/sdcard/.phone-backup-del-9-1-3.part' ] && [ ! -L '/sdcard/.phone-backup-del-9-1-3.part' ] && mv '/sdcard/it'\\''s $x.txt' '/sdcard/.phone-backup-del-9-1-3.part' && { [ \"$(sha256sum < '/sdcard/.phone-backup-del-9-1-3.part' | cut -d' ' -f1)\" = 'ab' ] && rm -f '/sdcard/.phone-backup-del-9-1-3.part' && [ ! -e '/sdcard/.phone-backup-del-9-1-3.part' ] && echo DEL:3 || { [ -e '/sdcard/it'\\''s $x.txt' ] || [ -L '/sdcard/it'\\''s $x.txt' ] && echo KEPT:3 || mv '/sdcard/.phone-backup-del-9-1-3.part' '/sdcard/it'\\''s $x.txt'; }; }"
        );
    }

    #[test]
    fn only_files_the_phone_reports_count_as_deleted() {
        let out = "DEL:0\nDEL:2\nsha256sum: x: No such file\nDEL:9\nDEL:x\n  DEL:1  \nKEPT:7\n";
        let all = [0, 1, 2];
        assert_eq!(deleted_in(out, &all).0, HashSet::from([0, 1, 2]));
        assert!(deleted_in(out, &all).1.is_empty());
        assert!(deleted_in("", &all).0.is_empty());
        // A reply for one batch cannot report a file that is not in it.
        assert_eq!(deleted_in(out, &[2]).0, HashSet::from([2]));
        // A last line cut off midway is not trusted.
        assert_eq!(
            deleted_in("DEL:1\nDEL:13", &[1, 13]),
            (HashSet::from([1]), HashSet::new())
        );
    }

    /// A phone where every shell line works, but checking or deleting big files takes it past
    /// the one-minute limit of a plain to-the-end line.
    struct SlowToHash<R>(R);

    impl<R: Fn(&str) -> String + Send + Sync> Device for SlowToHash<R> {
        fn serial(&self) -> &str {
            "test"
        }
        fn id(&self) -> String {
            "test".into()
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            Ok((self.0)(line))
        }
        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            if line.contains("sha256sum '") || line.contains("mv ") {
                return Err("timed out".into());
            }
            self.shell(line)
        }
        fn shell_through(&self, line: &str) -> Result<String, String> {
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
            true
        }
    }

    #[test]
    fn big_videos_that_take_the_phone_minutes_are_still_matched_and_counted() {
        let (_dir, dir) = real_dir();
        let video = saved(&dir, "/sdcard/DCIM/v.mp4", "a long video");
        let sum = video.2.clone();
        let phone = SlowToHash(move |line: &str| {
            if line.starts_with("sha256sum /dev/null") {
                // The SHA-256 of nothing: this phone can make checksums.
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  /dev/null\n"
                    .into()
            } else if line.starts_with("stat -c") {
                "12 /sdcard/DCIM/v.mp4\n".into()
            } else if line.starts_with("sha256sum '") {
                format!("{sum}  /sdcard/DCIM/v.mp4\nphone-backup-done\n")
            } else if line.contains("mv ") {
                "DEL:0\nphone-backup-deleted\n".into()
            } else {
                String::new()
            }
        });

        let (found, left) = match_on_phone(&phone, &dir, std::slice::from_ref(&video)).unwrap();
        let msg = delete_from_phone(&phone, &dir, &found).unwrap();

        assert_eq!((found.len(), left), (1, 0));
        assert!(msg.starts_with("Deleted 1 file from the phone"), "{msg}");
    }

    #[test]
    fn a_kept_file_is_named_in_the_result() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/DCIM/a.jpg", "photo");
        let phone = ShellOnly {
            run: |_: &str| Some("KEPT:0\nphone-backup-deleted\n".to_string()),
            there: || true,
        };

        let msg = delete_from_phone(&phone, &dir, &[file]).unwrap();

        assert!(msg.starts_with("Deleted 0 files"), "{msg}");
        assert!(
            msg.contains("1 file changed and another file took its place while being deleted, so it stayed on the phone under another name, for example /sdcard/DCIM/.phone-backup-del-"),
            "{msg}"
        );
        assert!(!msg.contains("because it changed there"), "{msg}");
    }

    #[test]
    fn a_backup_kept_in_a_linked_folder_is_checked_from_its_own_root() {
        let (_dir, dir) = real_dir();
        let real = dir.join("real");
        fs::create_dir_all(&real).unwrap();
        let root = dir.join("linked");
        crate::disk::link_folder(&real, &root);
        let file = saved(&root, "/sdcard/a", "abc");

        assert!(local_copy_matches(&root, &file));
    }

    #[test]
    fn deleting_from_an_sd_card_rescans_that_card() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/storage/1A2B-3C4D/DCIM/a.jpg", "photo");
        let said = std::sync::Mutex::new(Vec::new());
        let phone = ShellOnly {
            run: |line: &str| {
                said.lock().unwrap().push(line.to_string());
                let out = if line.contains("mv ") {
                    "DEL:0\nphone-backup-deleted\n"
                } else {
                    ""
                };
                Some(out.to_string())
            },
            there: || true,
        };

        let msg = delete_from_phone(&phone, &dir, &[file]).unwrap();

        assert!(msg.starts_with("Deleted 1 file"), "{msg}");
        let said = said.lock().unwrap();
        assert!(
            said.iter()
                .any(|l| l.contains("scan_volume --arg '1a2b-3c4d'")),
            "{said:?}"
        );
        assert!(!said.iter().any(|l| l.contains("external_primary")));
    }

    #[test]
    fn a_cut_off_delete_answer_is_not_counted_as_left_on_the_phone() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/DCIM/a.jpg", "photo");
        let phone = ShellOnly {
            run: |line: &str| {
                Some(if line.contains("mv ") {
                    "phone-backup-del".to_string()
                } else {
                    String::new()
                })
            },
            there: || true,
        };

        let msg = delete_from_phone(&phone, &dir, &[file]).unwrap();

        assert!(!msg.contains("stayed on the phone"), "{msg}");
        assert!(msg.contains("answer was cut short"), "{msg}");
        assert!(msg.contains("may already have been deleted"), "{msg}");
        assert!(msg.contains("Check the phone again"), "{msg}");
    }

    #[test]
    fn a_phone_that_does_not_answer_deletes_nothing() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/a.jpg", "photo");

        let msg = delete_from_phone(&silent(), &dir, &[file]).unwrap();

        assert!(msg.starts_with("Deleted 0 files"), "{msg}");
        assert!(
            msg.contains("The phone's answer was cut short for 1 file"),
            "{msg}"
        );
        assert!(!msg.contains("stayed on the phone"), "{msg}");
    }

    /// Windows keeps the hold; elsewhere any program can still change a file.
    #[cfg(windows)]
    #[test]
    fn the_backup_copy_cannot_change_while_the_phone_deletes() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/a.jpg", "photo");
        let copy = file.3.clone();
        let tried = std::sync::Mutex::new(Vec::new());
        // Another program tries to change and delete the copy while the phone step runs.
        let phone = ShellOnly {
            run: |_: &str| {
                let mut t = tried.lock().unwrap();
                t.push(fs::write(&copy, "changed").is_err());
                t.push(fs::remove_file(&copy).is_err());
                None
            },
            there: || true,
        };

        delete_from_phone(&phone, &dir, &[file]).unwrap();

        let tried = tried.into_inner().unwrap();
        assert!(!tried.is_empty() && tried.iter().all(|&refused| refused));
        assert_eq!(fs::read_to_string(&copy).unwrap(), "photo");
        // Once the phone step ends, the copy is let go.
        fs::remove_file(&copy).unwrap();
    }

    /// The Linux twin of the test above: a copy another program changes right before the
    /// phone deletes keeps the phone file.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_backup_copy_changed_right_before_the_phone_delete_keeps_the_phone_file() {
        let replaced = |copy: &Path| {
            // Saved whole under another name, then put in its place, as most programs save.
            let new = copy.with_extension("new");
            fs::write(&new, "PHOTO").unwrap();
            fs::rename(new, copy).unwrap();
        };
        let edited = |copy: &Path| {
            let mut file = fs::OpenOptions::new().append(true).open(copy).unwrap();
            std::io::Write::write_all(&mut file, b" edited").unwrap();
        };
        for change in [&replaced as &dyn Fn(&Path), &edited] {
            let (_dir, dir) = real_dir();
            let file = saved(&dir, "/sdcard/a.jpg", "photo");
            let copy = file.3.clone();
            let sent = std::sync::atomic::AtomicUsize::new(0);
            let phone = ShellOnly {
                run: |line: &str| {
                    if line.contains("mv ") {
                        sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    Some(String::new())
                },
                there: || true,
            };

            let msg = delete_from_phone_with(&phone, &dir, &[file], &|| change(&copy)).unwrap();

            assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), 0);
            assert!(
                msg.contains("1 file stayed on the phone because its copy in the backup changed"),
                "{msg}"
            );
        }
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

        let e = delete_from_phone(&unplugged_midway(), &dir, &[file]).unwrap_err();

        assert!(
            e.starts_with("The phone was disconnected while deleting."),
            "{e}"
        );
    }

    /// Backup copies of `n` photos with long names, enough for several delete lines.
    fn many_saved(dir: &Path, n: usize) -> Vec<OnPhone> {
        (0..n)
            .map(|i| {
                saved(
                    dir,
                    &format!("/sdcard/DCIM/{}{i:03}.jpg", "p".repeat(150)),
                    "photo",
                )
            })
            .collect()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_files_of_the_line_the_phone_runs_are_held_open() {
        let (_dir, dir) = real_dir();
        let files = many_saved(&dir, 60);
        // For each delete line: how many steps it has, and how many backup files are open.
        let lines = std::sync::Mutex::new(Vec::new());
        let open_here = || {
            fs::read_dir("/proc/self/fd")
                .unwrap()
                .flatten()
                .filter(|fd| fs::read_link(fd.path()).is_ok_and(|to| to.starts_with(&dir)))
                .count()
        };
        let phone = ShellOnly {
            run: |line: &str| {
                if line.contains("mv ") {
                    let steps = line.matches("echo DEL:").count();
                    lines.lock().unwrap().push((steps, open_here()));
                }
                Some(String::new())
            },
            there: || true,
        };

        delete_from_phone(&phone, &dir, &files).unwrap();

        let lines = lines.into_inner().unwrap();
        assert!(lines.len() > 1, "{lines:?}");
        assert_eq!(lines.iter().map(|(steps, _)| steps).sum::<usize>(), 60);
        assert!(lines.iter().all(|(steps, open)| steps == open), "{lines:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_drive_writes_out_the_backup_before_the_first_phone_delete() {
        let (_dir, dir) = real_dir();
        let files = many_saved(&dir, 60);
        let before = disk::drive_flushes();
        // How many times the drive had written out when each delete line was sent.
        let lines = std::sync::Mutex::new(Vec::new());
        let phone = ShellOnly {
            run: |line: &str| {
                if line.contains("mv ") {
                    lines.lock().unwrap().push(disk::drive_flushes() - before);
                }
                Some(String::new())
            },
            there: || true,
        };

        delete_from_phone(&phone, &dir, &files).unwrap();

        let lines = lines.into_inner().unwrap();
        assert!(lines.len() > 1, "{lines:?}");
        assert!(lines.iter().all(|&flushed| flushed == 1), "{lines:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn nothing_is_deleted_from_the_phone_when_the_drive_cannot_write_the_backup_out() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/a.jpg", "photo");
        let sent = std::sync::atomic::AtomicUsize::new(0);
        let phone = ShellOnly {
            run: |line: &str| {
                if line.contains("mv ") {
                    sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                Some(String::new())
            },
            there: || true,
        };

        disk::fail_writes_at(Some(disk::WriteStep::Sync));
        let e = delete_from_phone(&phone, &dir, &[file]).unwrap_err();
        disk::fail_writes_at(None);

        assert!(e.starts_with("Nothing was deleted from the phone"), "{e}");
        assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[test]
    fn no_delete_line_goes_to_a_phone_unplugged_after_the_first() {
        let (_dir, dir) = real_dir();
        let files = many_saved(&dir, 60);
        let sent = std::sync::atomic::AtomicUsize::new(0);
        let phone = ShellOnly {
            run: |line: &str| {
                if line.contains("mv ") {
                    sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                Some(String::new())
            },
            there: || sent.load(std::sync::atomic::Ordering::Relaxed) == 0,
        };

        let e = delete_from_phone(&phone, &dir, &files).unwrap_err();

        assert!(
            e.starts_with("The phone was disconnected while deleting."),
            "{e}"
        );
        assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[test]
    fn a_changed_backup_copy_keeps_the_phone_file() {
        let (_dir, dir) = real_dir();
        let file = saved(&dir, "/sdcard/a.jpg", "photo");
        fs::write(&file.3, "PHOTO").unwrap();

        let msg = delete_from_phone(&silent(), &dir, &[file]).unwrap();

        assert!(
            msg.contains("1 file stayed on the phone because its copy in the backup changed"),
            "{msg}"
        );
    }

    /// Runs the phone's shell lines on this computer, with `/sdcard/` in a temporary folder.
    #[cfg(unix)]
    mod on_this_computer {
        use super::*;
        use std::sync::atomic::Ordering;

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

        /// The backup folder beside the phone folder `sdcard` of `phone_and_backup`.
        fn backup_of(sdcard: &str) -> PathBuf {
            Path::new(sdcard).with_file_name("backup")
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

            let (found, left) =
                match_on_phone(&local_phone(&sdcard), &backup_of(&sdcard), &wanted).unwrap();

            let found: Vec<&str> = found.iter().map(|f| f.0.as_str()).collect();
            assert_eq!(found, ["/sdcard/a.jpg", "/sdcard/it's $x.txt"]);
            assert_eq!(left, 1);
        }

        #[test]
        fn stop_ends_the_delete_between_lines_and_says_what_is_left() {
            let names: Vec<String> = (0..40).map(|i| format!("photo {i:02}.jpg")).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let (_dir, sdcard, wanted) = phone_and_backup(&names);
            let cancel = job::Cancel::new();
            let _job = cancel.enter();
            let phone = local_phone(&sdcard);
            let lines = std::sync::atomic::AtomicUsize::new(0);
            // Stop is pressed while the phone runs the first delete line.
            let stops_after_one_line = ShellOnly {
                run: |line: &str| {
                    let out = phone.shell(line).ok();
                    if line.contains(DELETED) && lines.fetch_add(1, Ordering::SeqCst) == 0 {
                        cancel.stop();
                    }
                    out
                },
                there: || true,
            };

            let msg =
                delete_from_phone(&stops_after_one_line, &backup_of(&sdcard), &wanted).unwrap();

            let left = fs::read_dir(&sdcard).unwrap().count();
            let deleted = names.len() - left;
            assert_eq!(lines.load(Ordering::SeqCst), 1, "no line runs after Stop");
            assert!(deleted > 0 && left > 0, "{deleted} deleted, {left} left");
            assert!(
                msg.starts_with(&format!(
                    "You stopped deleting. Deleted {deleted} files from the phone"
                )),
                "{msg}"
            );
            assert!(
                msg.contains(&format!(
                    "{left} files stayed on the phone because they had not been reached."
                )),
                "{msg}"
            );
            assert!(!msg.contains("changed there"), "{msg}");
        }

        #[test]
        fn stop_during_the_check_deletes_nothing() {
            let (_dir, sdcard, wanted) = phone_and_backup(&["a.jpg", "b.jpg"]);
            let cancel = job::Cancel::new();
            let _job = cancel.enter();
            let phone = local_phone(&sdcard);
            // Stop is pressed while the phone reports the files' sizes.
            let stops_while_sizing = ShellOnly {
                run: |line: &str| {
                    if line.starts_with("stat") {
                        cancel.stop();
                    }
                    phone.shell(line).ok()
                },
                there: || true,
            };

            let e = match_on_phone(&stops_while_sizing, &backup_of(&sdcard), &wanted).unwrap_err();

            assert_eq!(e, CHECK_STOPPED);
            assert_eq!(fs::read_dir(&sdcard).unwrap().count(), 2);
        }

        #[test]
        fn deletes_files_that_still_match() {
            let (_dir, sdcard, wanted) = phone_and_backup(&["a.jpg", "it's $x.txt"]);

            let msg =
                delete_from_phone(&local_phone(&sdcard), &backup_of(&sdcard), &wanted).unwrap();

            assert!(msg.starts_with("Deleted 2 files from the phone"), "{msg}");
            assert_eq!(fs::read_dir(&sdcard).unwrap().count(), 0);
        }

        #[test]
        fn delete_step_hashes_the_file_it_moved_aside() {
            let (_dir, sdcard, wanted) = phone_and_backup(&["a.jpg"]);
            let real = Path::new(&sdcard).join("a.jpg");
            let moved = Path::new(&sdcard).join(".phone-backup-del-t-0.part");
            // Another app saves a new file at the name the moment the old one is moved aside.
            let step = delete_step(
                0,
                &real.to_string_lossy(),
                &moved.to_string_lossy(),
                &wanted[0].2,
            )
            .replacen(" && {", " && echo new > \"$NEW\" && {", 1);

            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(&step)
                .env("NEW", &real)
                .output()
                .unwrap();

            assert_eq!(String::from_utf8_lossy(&out.stdout), "DEL:0\n");
            assert_eq!(fs::read_to_string(&real).unwrap(), "new\n");
            assert!(!moved.exists());
        }

        #[test]
        fn a_changed_file_whose_name_was_taken_stays_under_its_private_name() {
            let (_dir, sdcard, wanted) = phone_and_backup(&["a.jpg"]);
            let real = Path::new(&sdcard).join("a.jpg");
            let moved = Path::new(&sdcard).join(".phone-backup-del-t-0.part");
            let step = delete_step(
                0,
                &real.to_string_lossy(),
                &moved.to_string_lossy(),
                &wanted[0].2,
            )
            .replacen(
                " && {",
                " && echo more >> \"$OLD\" && echo new > \"$NEW\" && {",
                1,
            );

            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(&step)
                .env("OLD", &moved)
                .env("NEW", &real)
                .output()
                .unwrap();

            assert_eq!(String::from_utf8_lossy(&out.stdout), "KEPT:0\n");
            assert_eq!(fs::read_to_string(&real).unwrap(), "new\n");
            assert_eq!(fs::read_to_string(&moved).unwrap(), "same\nmore\n");
        }

        #[test]
        fn a_changed_file_goes_back_to_its_name() {
            let (_dir, sdcard, wanted) = phone_and_backup(&["a.jpg"]);
            fs::write(Path::new(&sdcard).join("a.jpg"), "edited\n").unwrap();

            let msg =
                delete_from_phone(&local_phone(&sdcard), &backup_of(&sdcard), &wanted).unwrap();

            assert!(
                msg.contains("1 file stayed on the phone because it changed there"),
                "{msg}"
            );
            let names: Vec<_> = fs::read_dir(&sdcard)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(names, ["a.jpg"]);
        }

        #[test]
        fn a_file_edited_after_it_was_checked_stays() {
            let (_dir, sdcard, wanted) = phone_and_backup(&["a.jpg", "edited.jpg"]);
            let phone = local_phone(&sdcard);
            let (matched, _) = match_on_phone(&phone, &backup_of(&sdcard), &wanted).unwrap();
            assert_eq!(matched.len(), 2);
            // Edited in place on the phone between the check and the delete.
            fs::write(Path::new(&sdcard).join("edited.jpg"), "new!\n").unwrap();

            let msg = delete_from_phone(&phone, &backup_of(&sdcard), &matched).unwrap();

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
        fn free_up_space_keeps_a_file_replaced_just_before_its_delete() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            // On a phone without sha256sum Free up space stops at its check, before any delete
            // (frees_space_without_deleting_changed_files).
            if !phone::AdbDevice::new(&serial).can_hash() {
                return;
            }
            let (path, moved) = (
                "/sdcard/E2E/free/a.txt",
                "/sdcard/E2E/free/.phone-backup-del-t-0.part",
            );
            phone::shell(
                &serial,
                "mkdir -p /sdcard/E2E/free && echo same > /sdcard/E2E/free/a.txt",
            );
            let sum = hex(&{
                use sha2::Digest;
                sha2::Sha256::digest(b"same\n")
            });
            // Another app saves a new file at the name the moment the old one is moved aside.
            let step = delete_step(0, path, moved, &sum).replacen(
                " && {",
                &format!(" && echo new > {} && {{", phone::sh_quote(path)),
                1,
            );

            let said = phone::shell(&serial, &format!("trap '' HUP PIPE; {step}"));

            let left = phone::shell(&serial, &format!("cat {path}; ls -a /sdcard/E2E/free"));
            phone::shell_each(&serial, "rm -rf", &["/sdcard/E2E/free"]);
            assert_eq!(said.trim(), "DEL:0");
            assert!(left.starts_with("new"), "{left}");
            assert!(!left.contains(".phone-backup-del-"), "{left}");
        }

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
            if !device.can_hash() {
                let e = match_on_phone(&device, dir.path(), &wanted).unwrap_err();
                let on_phone =
                    phone::shell_each(&serial, "find", &["/sdcard/E2E/free", "-type", "f"]);
                phone::shell_each(&serial, "rm -rf", &["/sdcard/E2E/free"]);
                assert_eq!(e, NO_CHECKSUMS);
                assert_eq!(on_phone.lines().count(), names.len(), "{on_phone}");
                return;
            }
            let (matched, left) = match_on_phone(&device, dir.path(), &wanted).unwrap();
            assert_eq!((matched.len(), left), (5, 1), "{matched:?}");
            // Changed on the phone after the check: it must stay.
            phone::shell(&serial, "echo more >> /sdcard/E2E/free/edited.txt");

            let msg = delete_from_phone(&device, dir.path(), &matched).unwrap();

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

        /// Checklist steps 43 and 44: hundreds of files with long names are deleted in lines the
        /// phone accepts, and one changed on the phone after the check stays, as the result says.
        /// A phone without sha256sum deletes nothing and says why.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn free_up_space_sends_long_lists_and_keeps_a_file_changed_after_the_check() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            let dir = tempfile::tempdir().unwrap();
            let free = dir.path().join("files").join("E2E").join("free-long");
            fs::create_dir_all(&free).unwrap();
            let long = "a fairly long name ".repeat(5);
            for i in 0..300 {
                fs::write(
                    free.join(format!("{i:03} {}.txt", long.trim_end())),
                    "same\n",
                )
                .unwrap();
            }
            fs::write(free.join("edited.txt"), "same\n").unwrap();
            phone::shell_each(&serial, "rm -rf", &["/sdcard/E2E/free-long"]);
            let pushed = phone::adb()
                .args(["-s", &serial, "push"])
                .arg(&free)
                .arg("/sdcard/E2E/")
                .output()
                .unwrap();
            assert!(pushed.status.success(), "{pushed:?}");
            let chosen: HashSet<PathBuf> = restore::backup_files(dir.path(), None)
                .unwrap()
                .into_iter()
                .map(|(p, ..)| p)
                .collect();
            let all: Vec<PathBuf> = chosen.iter().cloned().collect();
            backup::update_sums(dir.path(), &[], &all, &|_| {}).unwrap();
            let wanted = chosen_on_phone(dir.path(), &chosen).unwrap();
            let device = phone::AdbDevice::new(&serial);
            let on_phone =
                || phone::shell_each(&serial, "find", &["/sdcard/E2E/free-long", "-type", "f"]);
            if !device.can_hash() {
                let e = match_on_phone(&device, dir.path(), &wanted).unwrap_err();
                let left = on_phone();
                phone::shell_each(&serial, "rm -rf", &["/sdcard/E2E/free-long"]);
                assert_eq!(e, NO_CHECKSUMS);
                assert_eq!(left.lines().count(), 301, "{left}");
                return;
            }
            let (matched, left) = match_on_phone(&device, dir.path(), &wanted).unwrap();
            assert_eq!((matched.len(), left), (301, 0));
            phone::shell(&serial, "echo more >> /sdcard/E2E/free-long/edited.txt");

            let msg = delete_from_phone(&device, dir.path(), &matched).unwrap();

            let left = on_phone();
            phone::shell_each(&serial, "rm -rf", &["/sdcard/E2E/free-long"]);
            assert!(msg.starts_with("Deleted 300 files"), "{msg}");
            assert!(
                msg.contains("1 file stayed on the phone because it changed there"),
                "{msg}"
            );
            assert_eq!(left.trim(), "/sdcard/E2E/free-long/edited.txt");
        }
    }
}
