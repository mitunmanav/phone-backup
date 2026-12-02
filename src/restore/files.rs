//! Restoring saved files to a phone, as they are now or as of an earlier run.

use crate::backup::{Job, Pick, RESTORE_REPORT, rel, renamed, save_report, too_long};
use crate::job::{LOCKED, Msg, hold, stopped};
use crate::library::as_of;
use crate::password::locked;
use crate::phone::{DISCONNECTED, adb, connected, run, sh_quote, shell, shell_each};
use crate::restore::apps::restore_apps;
use crate::restore::personal::restore_personal;
use crate::store::{copy_plain, is_sealed, plain_path, plain_size, root_of};
use crate::words::{files, or_list, size, were};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Files saved in a backup folder and the phone path each goes back to: `files` goes to
/// /sdcard, `sdcard_<card>` to that SD card when the phone has it. Also returns the cards the
/// phone lacks. App folders (Android/data, Android/obb) are left out: the apps own those.
/// `volumes` lists the phone's cards (`ls /storage`); None keeps every card.
pub fn saved_files(
    folder: &Path,
    volumes: Option<&str>,
) -> Result<(Vec<Job>, Vec<String>), String> {
    // The `files` folder itself works as well as the phone's folder.
    let folder = if folder.file_name().is_some_and(|n| n == "files") {
        folder.parent().unwrap_or(folder)
    } else {
        folder
    };
    let mut roots = Vec::new();
    let mut missing = Vec::new();
    for entry in fs::read_dir(folder)
        .map_err(|e| format!("Cannot open {}: {e}", folder.display()))?
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "files" {
            roots.push((entry.path(), "/sdcard".to_string()));
        } else if let Some(card) = name.strip_prefix("sdcard_") {
            if volumes.is_none_or(|v| v.split_whitespace().any(|v| v == card)) {
                roots.push((entry.path(), format!("/storage/{card}")));
            } else {
                missing.push(card.to_string());
            }
        }
    }
    if roots.is_empty() {
        return Err("This folder has no saved files. Choose the phone's backup folder, the one that holds the files folder.".into());
    }
    let renamed = renamed(folder);
    let mut jobs = Vec::new();
    for (local_root, remote_root) in roots {
        let mut stack = vec![local_root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = entry.path();
                let Ok(meta) = entry.metadata() else { continue };
                let rel = path
                    .strip_prefix(&local_root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let lower = rel.to_lowercase();
                if lower == "android/data" || lower == "android/obb" {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                } else {
                    // A sealed file goes back under its own name and size.
                    let plain = plain_path(&path);
                    let Some(len) = plain_size(&path, meta.len()) else {
                        continue;
                    };
                    let rel = plain
                        .strip_prefix(&local_root)
                        .unwrap_or(&plain)
                        .to_string_lossy()
                        .replace('\\', "/");
                    let key = plain
                        .strip_prefix(folder)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    let remote = renamed
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| format!("{remote_root}/{rel}"));
                    validate_restore_destination(&remote_root, &remote)?;
                    let mtime = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_secs() as i64);
                    jobs.push(Job {
                        remote,
                        size: len,
                        mtime,
                        local: path,
                    });
                }
            }
        }
    }
    jobs.sort_by(|a, b| a.remote.cmp(&b.remote));
    Ok((jobs, missing))
}

/// Imported rename mappings must stay inside the selected shared-storage root.
// See Android shared storage: https://developer.android.com/training/data-storage/shared
fn validate_restore_destination(root: &str, remote: &str) -> Result<(), String> {
    let relative = remote.strip_prefix(root).and_then(|p| p.strip_prefix('/'));
    let valid = relative.is_some_and(|p| {
        !p.contains('\\')
            && !p.chars().any(char::is_control)
            && p.split('/').all(|part| !matches!(part, "" | "." | ".."))
            && !matches!(
                p.to_ascii_lowercase()
                    .split('/')
                    .take(2)
                    .collect::<Vec<_>>()
                    .as_slice(),
                ["android", "data" | "obb"]
            )
    });
    if valid {
        Ok(())
    } else {
        Err("Backup contains an unsafe restore destination. Nothing was restored.".into())
    }
}

/// `saved_files` as the backup was right after run `version`; None for the latest. A file a
/// later run replaced is read from that run's history; one added later is left out.
fn saved_files_as_of(
    folder: &Path,
    volumes: Option<&str>,
    version: Option<&str>,
) -> Result<(Vec<Job>, Vec<String>), String> {
    let (mut jobs, missing) = saved_files(folder, volumes)?;
    if let Some(name) = version {
        let root = if folder.file_name().is_some_and(|n| n == "files") {
            folder.parent().unwrap_or(folder)
        } else {
            folder
        };
        let v = as_of(root, name);
        jobs = jobs
            .into_iter()
            .filter_map(|mut j| {
                let local = v.file(root, &rel(root, &j.local))?;
                if local != j.local {
                    let meta = fs::metadata(&local).ok()?;
                    j.size = plain_size(&local, meta.len())?;
                    j.mtime = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_secs() as i64);
                    j.local = local;
                }
                Some(j)
            })
            .collect();
    }
    Ok((jobs, missing))
}

/// Every file a backup could restore, with its size and time (Unix seconds), in phone-path
/// order, as of run `version` (None: the latest).
pub fn backup_files(
    folder: &Path,
    version: Option<&str>,
) -> Result<Vec<(PathBuf, u64, i64)>, String> {
    Ok(saved_files_as_of(folder, None, version)?
        .0
        .into_iter()
        .map(|j| (j.local, j.size, j.mtime))
        .collect())
}

/// Reasons a file may not be worth restoring, as bits of `flags`; also the button and row words.
pub const FLAGS: [(u8, &str); 4] = [
    (1, "large"),
    (2, "duplicate"),
    (4, "over 3 years old"),
    (8, "empty"),
];

/// For each file: 1 over 1 GB, 2 the same name and size as an earlier file, 4 not changed in
/// over 3 years before `now`, 8 zero bytes.
pub fn flags(list: &[(PathBuf, u64, i64)], now: i64) -> Vec<u8> {
    let mut seen = HashSet::new();
    list.iter()
        .map(|(path, size, mtime)| {
            let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase());
            let mut f = 0;
            if *size >= 1_000_000_000 {
                f |= 1;
            }
            if !seen.insert((name, *size)) {
                f |= 2;
            }
            if *mtime > 0 && now - mtime > 3 * 365 * 86_400 {
                f |= 4;
            }
            if *size == 0 {
                f |= 8;
            }
            f
        })
        .collect()
}

/// Copies the photos and files of a backup back to the phone, skipping any file the phone
/// already has, so restoring twice copies nothing twice and nothing on the phone is replaced.
/// With `check`, copies nothing and says what a restore would do. `only` limits it to those
/// files of the backup, and `version` to the backup as of that run. Also returns how many files
/// could not be copied.
pub fn restore_files(
    serial: &str,
    folder: &Path,
    only: Option<&HashSet<PathBuf>>,
    version: Option<&str>,
    check: bool,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    if !connected(serial) {
        return Err(DISCONNECTED.into());
    }
    let volumes = shell(serial, "ls /storage");
    let (mut jobs, missing) = saved_files_as_of(folder, Some(&volumes), version)?;
    jobs.retain(|j| only.is_none_or(|o| o.contains(&j.local)));
    if let Some(sealed) = jobs.iter().find(|j| is_sealed(&j.local))
        && let Some(root) = root_of(&sealed.local)
        && locked(&root)
    {
        report(Msg::Locked(root));
        return Err(LOCKED.into());
    }
    let total = jobs.len();

    report(Msg::Status("Checking what is already on the phone…".into()));
    // "/sdcard" or "/storage/<card>": the storage each file goes to.
    let root_of = |remote: &str| -> String {
        if remote.starts_with("/sdcard/") {
            "/sdcard".into()
        } else {
            remote.splitn(4, '/').take(3).collect::<Vec<_>>().join("/")
        }
    };
    let roots: std::collections::BTreeSet<String> =
        jobs.iter().map(|j| root_of(&j.remote)).collect();
    let mut on_phone = HashSet::new();
    for root in &roots {
        // Android's shared storage ignores letter case, so compare names in lower case.
        on_phone.extend(
            shell(serial, &format!("find {}/ -type f", sh_quote(root)))
                .lines()
                .map(str::to_lowercase),
        );
    }
    if stopped() {
        return Err("You stopped the restore. Nothing was copied.".into());
    }
    if !connected(serial) {
        return Err(DISCONNECTED_RESTORE.into());
    }
    jobs.retain(|j| !on_phone.contains(&j.remote.to_lowercase()));
    let skipped = total - jobs.len();

    let to_copy = jobs.len();
    let needed: u64 = jobs.iter().map(|j| j.size).sum();
    // Each storage (the phone, an SD card) has its own free space.
    for root in &roots {
        let here: u64 = jobs
            .iter()
            .filter(|j| root_of(&j.remote) == *root)
            .map(|j| j.size)
            .sum();
        if here == 0 {
            continue;
        }
        let free = shell(serial, &format!("stat -f -c '%a %S' {}", sh_quote(root)));
        if let Some(free) = free
            .split_once(' ')
            .and_then(|(a, b)| Some(a.parse::<u64>().ok()? * b.trim().parse::<u64>().ok()?))
        {
            let place = if root == "/sdcard" {
                "the phone"
            } else {
                "the SD card"
            };
            // 200 MB spare so the phone itself is not left with full storage.
            if here + 200_000_000 > free {
                return Err(format!(
                    "Not enough space on {place}: the restore needs {}, but only {} is free. Free up space on {place} first.",
                    size(here),
                    size(free)
                ));
            }
        }
    }
    let no_card = format!(
        " This phone has no SD card named {}, so those files cannot be restored.",
        or_list(&missing)
    );
    if check {
        let mut msg = format!(
            "Files: will copy {} ({}) to the phone. {} already on the phone will be skipped; nothing is replaced.",
            files(to_copy),
            size(needed),
            files(skipped)
        );
        if !missing.is_empty() {
            msg += &no_card;
        }
        return Ok((msg, 0));
    }

    // One `adb push` per folder, like the backup. With several files adb needs the folder to exist.
    let mut by_dir: BTreeMap<&str, Vec<&Job>> = BTreeMap::new();
    for job in &jobs {
        by_dir
            .entry(job.remote.rsplit_once('/').map_or("/sdcard", |d| d.0))
            .or_default()
            .push(job);
    }
    shell_each(
        serial,
        "mkdir -p",
        &by_dir.keys().copied().collect::<Vec<_>>(),
    );

    let tmp = std::env::temp_dir().join(format!("phone-backup-push-{}", std::process::id()));
    let mut tried: Vec<&Job> = Vec::new();
    // Files found on the phone only just before their push, and files not sent because the
    // phone could not say whether they were there.
    let (mut late, mut unchecked): (usize, Vec<&Job>) = (0, Vec::new());
    'dirs: for (dir, group) in &by_dir {
        // Pushing into a folder keeps the local name, so renamed files go one by one to their full path.
        let alone = |j: &Job| {
            too_long(&j.local)
                || j.local.file_name().and_then(|n| n.to_str()) != j.remote.rsplit('/').next()
        };
        let (single, many): (Vec<&Job>, Vec<&Job>) = group.iter().partition(|j| alone(j));
        // 100 paths of at most 240 characters stay under Windows' 32,767-character command line.
        for batch in many.chunks(100).chain(single.chunks(1)) {
            report(Msg::Progress {
                done: tried.len(),
                total: to_copy,
                now: dir.to_string(),
            });
            if hold() {
                break 'dirs;
            }
            // The list read before may have missed a folder the phone would not show; a file
            // there now is never replaced. When the phone cannot say, the batch is not sent.
            let there = present(serial, batch.iter().map(|j| j.remote.as_str()));
            if stopped() {
                break 'dirs;
            }
            let Some(there) = there else {
                unchecked.extend(batch);
                continue;
            };
            let (now_there, batch): (Vec<&Job>, Vec<&Job>) =
                batch.iter().partition(|j| there.contains(&j.remote));
            late += now_there.len();
            if batch.is_empty() {
                continue;
            }
            let mut c = adb();
            c.args(["-s", serial, "push"]);
            if alone(batch[0]) {
                let mut src = batch[0].local.clone();
                if is_sealed(&src) {
                    // Opened into a temporary file first; it is deleted with the folder below.
                    let short = tmp.join("file");
                    let opened =
                        fs::create_dir_all(&tmp).and_then(|()| copy_plain(&src, &short, None));
                    if opened.is_err() {
                        tried.extend(batch);
                        continue;
                    }
                    src = short;
                } else if too_long(&src) {
                    // adb.exe cannot read past 260 characters; Rust's fs can, so copy short and push.
                    let short = tmp.join("file");
                    let _ = fs::create_dir_all(&tmp);
                    // A failed copy would push the previous file's copy; not sent, it counts as failed below.
                    if fs::copy(&src, &short).is_err() {
                        tried.extend(batch);
                        continue;
                    }
                    src = short;
                }
                c.arg(src).arg(&batch[0].remote);
            } else {
                c.args(batch.iter().map(|j| &j.local))
                    .arg(format!("{dir}/"));
            }
            run(c);
            tried.extend(batch);
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    report(Msg::Progress {
        done: tried.len(),
        total: to_copy,
        now: String::new(),
    });

    // Check every file sent. A wrong size means the copy broke off (Stop or a pulled cable);
    // the phone did not have that file before, so removing the broken copy loses nothing.
    let sent: Vec<&str> = tried.iter().map(|j| j.remote.as_str()).collect();
    let sizes: std::collections::HashMap<String, u64> =
        shell_each(serial, "stat -c '%s %n'", &sent)
            .lines()
            .filter_map(|l| {
                l.split_once(' ')
                    .and_then(|(s, p)| Some((p.to_string(), s.parse().ok()?)))
            })
            .collect();
    let mut broken: Vec<&Job> = tried
        .iter()
        .copied()
        .filter(|j| sizes.get(&j.remote) != Some(&j.size))
        .collect();
    shell_each(
        serial,
        "rm -f",
        &broken
            .iter()
            .filter(|j| sizes.contains_key(&j.remote))
            .map(|j| j.remote.as_str())
            .collect::<Vec<_>>(),
    );
    let copied = tried.len() - broken.len();
    broken.extend(unchecked);
    let skipped = skipped + late;

    // Android 10+ rescans on request so the Gallery shows the files; older phones do it on restart.
    let sdk: u32 = shell_each(serial, "getprop", &["ro.build.version.sdk"])
        .trim()
        .parse()
        .unwrap_or(0);
    if copied > 0 && sdk >= 29 {
        shell_each(
            serial,
            "content call --uri content://media --method scan_volume --arg",
            &["external_primary"],
        );
    }

    if stopped() {
        return Err(format!(
            "You stopped the restore. {} {} copied back and stay on the phone.",
            files(copied),
            were(copied)
        ));
    }
    if !connected(serial) {
        return Err(DISCONNECTED_RESTORE.into());
    }
    let mut msg = format!(
        "Copied {} back to the phone. {} {} already there.",
        files(copied),
        files(skipped),
        were(skipped)
    );
    if !broken.is_empty() {
        let names: Vec<&str> = broken.iter().take(3).map(|j| j.remote.as_str()).collect();
        msg += &format!(
            " {} could not be copied, for example {}. Restore again to retry.",
            files(broken.len()),
            names.join(", ")
        );
    }
    if copied > 0 && sdk < 29 {
        msg += " Restart the phone so the Gallery shows the restored photos.";
    }
    if !missing.is_empty() {
        msg += &no_card;
    }
    Ok((msg, broken.len()))
}

const DISCONNECTED_RESTORE: &str = "The phone was disconnected. Files copied so far stay on the phone; plug it back in and restore again to continue.";

/// Which of `remotes` exist on the phone now, or None when the phone did not answer in full.
fn present<'a>(serial: &str, remotes: impl Iterator<Item = &'a str>) -> Option<HashSet<String>> {
    let quoted: Vec<String> = remotes.map(sh_quote).collect();
    // The last line proves the whole check ran; a cut-off answer could miss a file.
    let out = shell(
        serial,
        &format!(
            r#"for f in {}; do [ -e "$f" ] && echo "$f"; done; echo {END}"#,
            quoted.join(" ")
        ),
    );
    let mut lines: Vec<&str> = out.lines().map(|l| l.trim_end_matches('\r')).collect();
    (lines.pop() == Some(END)).then(|| lines.into_iter().map(String::from).collect())
}

const END: &str = "phone-backup-checked";

/// Restores photos and files first, then apps, then contacts, calls, calendar and messages, from
/// one backup folder. With `check`, changes nothing on the phone and says what a restore would
/// do; otherwise saves the restore report in the backup folder. `phone` names the phone in that report. Also returns how many files
/// and apps failed.
/// `version` restores the backup as it was right after that run; None restores the latest.
/// Apps always come from the latest: an app's older installer is rarely wanted back.
#[allow(clippy::too_many_arguments)]
pub fn restore_version(
    serial: &str,
    phone: &str,
    folder: &Path,
    pick: Pick,
    only: Option<&HashSet<PathBuf>>,
    version: Option<&str>,
    check: bool,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    restore_in(
        (serial, phone),
        folder,
        pick,
        only,
        version,
        false,
        check,
        report,
    )
}

/// `restore` for phone (serial, name); with `apps_too`, `only` limits the apps as well as the files.
#[allow(clippy::too_many_arguments)]
pub(crate) fn restore_in(
    (serial, phone): (&str, &str),
    folder: &Path,
    pick: Pick,
    only: Option<&HashSet<PathBuf>>,
    version: Option<&str>,
    apps_too: bool,
    check: bool,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    let (mut said, mut failed) = (Vec::new(), 0);
    let mut keep = |(m, n)| {
        said.push(m);
        failed += n;
    };
    let mut result = Ok(());
    if pick.files {
        result = restore_files(serial, folder, only, version, check, report).map(&mut keep);
    }
    if pick.apps && result.is_ok() {
        let apps_only = only.filter(|_| apps_too);
        result = restore_apps(serial, folder, apps_only, check, report).map(&mut keep);
    }
    if pick.data && result.is_ok() {
        result =
            restore_personal((serial, phone), folder, pick.personal, check, report).map(&mut keep);
    }
    let result = match result {
        Ok(()) => Ok((
            said.into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
            failed,
        )),
        Err(e) => Err(said.into_iter().chain([e]).collect::<Vec<_>>().join("\n")),
    };
    if !check {
        let (Ok((text, _)) | Err(text)) = &result;
        let _ = save_report(
            &folder.join(RESTORE_REPORT),
            &format!("Restore to {phone}"),
            text,
        );
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_files_before_restore() {
        let now = 2_000_000_000;
        let list = [
            (PathBuf::from("a/IMG.jpg"), 5, now),
            (PathBuf::from("b/img.JPG"), 5, now),
            (PathBuf::from("b/img.JPG"), 6, now - 4 * 365 * 86_400),
            (PathBuf::from("big.mp4"), 2_000_000_000, 0),
            (PathBuf::from("e.txt"), 0, now),
        ];
        assert_eq!(flags(&list, now), [0, 2, 4, 1, 8]);
    }

    #[test]
    fn maps_saved_files_to_phone_paths() {
        let root =
            std::env::temp_dir().join(format!("phone-backup-restore-test-{}", std::process::id()));
        for f in [
            "files/DCIM/Camera/a.jpg",
            "files/Android/data/com.x/f",
            "files/Android/media/com.x/m.jpg",
            "sdcard_1234-AB/Music/s.mp3",
            "sdcard_9999-ZZ/x",
            "apps/com.x/base.apk",
        ] {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "abc").unwrap();
        }
        let (jobs, missing) = saved_files(&root, Some("emulated self 1234-AB")).unwrap();
        // Picking the files folder itself works too.
        let (again, _) = saved_files(&root.join("files"), Some("")).unwrap();
        // Listing for the picker keeps every card, even one this phone lacks.
        let all = backup_files(&root, None).unwrap();
        fs::remove_dir_all(&root).unwrap();
        let remotes: Vec<_> = jobs.iter().map(|j| j.remote.as_str()).collect();
        assert_eq!(
            remotes,
            [
                "/sdcard/Android/media/com.x/m.jpg",
                "/sdcard/DCIM/Camera/a.jpg",
                "/storage/1234-AB/Music/s.mp3"
            ]
        );
        assert_eq!(jobs[0].size, 3);
        assert_eq!(missing, ["9999-ZZ"]);
        assert_eq!(again.len(), 2);
        assert_eq!(all.len(), 4);
        assert!(all[0].2 > 0, "file times are read for the restore filter");
        assert!(saved_files(&root, None).is_err());
    }

    #[test]
    fn rejects_unsafe_restore_destinations() {
        for path in [
            "/data/local/file",
            "/sdcard-other/file",
            "/sdcard/../file",
            "/sdcard/a/./file",
            "/sdcard/a//file",
            "/sdcard/Android/DATA/file",
            "/sdcard/android/obb",
            "/sdcard/a\\b",
            "/sdcard/a\nfile",
            "/sdcard/",
        ] {
            assert!(super::validate_restore_destination("/sdcard", path).is_err());
        }
        assert!(super::validate_restore_destination("/sdcard", "/sdcard/DCIM/a.jpg").is_ok());
        assert!(
            super::validate_restore_destination("/storage/ABCD", "/storage/ABCD/a.jpg").is_ok()
        );
    }
}
