//! Backing up a phone over adb: listing, measuring and pulling its files and apps.

use crate::backup::checksums::{
    Before, CHECKSUMS, Hasher, Held, RENAMED, drop_sums, give_back_sums, load_renamed_counted,
    load_sum_file, normalize_sums, renamed_damage_note, save_renamed, saved_or_read, unhashed,
    update_sums_before, update_sums_with, write_sums,
};
use crate::backup::data::{keep_data, mms_attachments, sums_lost, vcard};
use crate::backup::listing::{END, listing, listing_command, parse_listing, parse_stat};
use crate::backup::local::{
    CHECKING_HERE, COUNT_EVERY, DATA, Disk, Stamp, app_too_big_for_fat32, backup_sum, checked_here,
    contents_differ, kept_bytes, phone_sums, remove_stale_pulling, too_big_for_fat32,
};
use crate::backup::mtp::add_tops;
use crate::backup::mtp::shared_serial;
use crate::backup::names::{Names, file_name, natural_on, unclashed};
use crate::backup::pull::{Arrived, Keep, pull};
use crate::backup::report::{held_files, write_report};
use crate::backup::tag::PHONE_TAG;
use crate::backup::{
    FolderList, FolderPhone, Kept, Pick, Settled, Summary, choose_folder, kind, lock_folder, tag,
};
use crate::disk::{
    BackupRel, BackupRoot, Bytes, FAT32_MOST, fits, fold_case, free_on, name_count, safe_name,
    stale_staging_note,
};
use crate::export::mms_tables;
use crate::job::{
    JobError, Msg, hold_phone, par_map, pause_mark, phone_tag_written, stopped, watch_phone_known,
};
use crate::library::{Recorder, gone_from};
use crate::password::crypt;
use crate::phone::{
    Device, Helper, LINE, STORAGES, adb, batches, helper, is_wifi, logged_for, sh_quote,
    storage_names,
};
use crate::restore::PERSONAL;
use crate::store::{plain_path, plain_rel};
use crate::words::{self, size};
use serde_json::Value;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One file to copy: remote path, its size and mtime (Unix seconds), and where it goes locally.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub(crate) remote: String,
    pub(crate) size: u64,
    pub(crate) mtime: i64,
    pub(crate) local: PathBuf,
}

/// The line for a phone file whose name has a line break, shown as ⏎.
pub(crate) fn not_backed_up(name: &str) -> String {
    let shown = name.replace("\r\n", "⏎").replace(['\n', '\r'], "⏎");
    format!(
        "{shown} was not backed up because its name has a line break in it. Rename it on the phone, then back up again."
    )
}

/// True for a "Permission denied" line of `find` or `stat` about an app's private folder
/// (`Android/data`, `Android/obb` or a folder inside them), which Android keeps shut on purpose.
pub(crate) fn app_folder_denied(line: &str) -> bool {
    let Some(said) = line.strip_suffix(": Permission denied") else {
        return false;
    };
    let path = said.split_once(": ").map_or(said, |(_, p)| p);
    let parts: Vec<String> = path
        .trim_matches(['\'', '"'])
        .to_lowercase()
        .split('/')
        .map(String::from)
        .collect();
    parts
        .windows(2)
        .any(|w| matches!(w, [a, b] if a == "android" && (b == "data" || b == "obb")))
}

/// The path inside the storage `remote_root` of `path`, as the listing gave it; None for a path
/// outside it. A doubled `/`, as some phones' `find` print, is not part of the path.
fn under<'a>(path: &'a str, remote_root: &str) -> Option<&'a str> {
    let rel = path.strip_prefix(remote_root)?.strip_prefix('/')?;
    Some(rel.trim_start_matches('/'))
}

/// Lists every installed app's installer files as `size mtime package path`, then the end line.
/// A failed package list says so, as an empty one would also mean "no apps". An app whose
/// installers could not all be listed is named after `APP_FAILED`. Installer paths are read a
/// line at a time and quoted, so one with a space stays whole.
///
/// `pm` can take half a second to start on an older phone, so it is not asked about each app.
/// `pm list packages -f` gives every app's `base.apk` (Android 6 writes `path=package`, and newer
/// folder names hold `=` too, so the package is what follows the last one), and Android keeps an
/// app's other installers beside it: at each start it reads every `.apk` in that folder as a piece
/// of the app. Only a folder as Android's installer makes it is read this way: in `/data/app`,
/// named after the app, holding `base.apk` and else only `split_….apk`. `pm path` is asked about
/// every other app, which includes one whose folder is shut, went away meanwhile or holds
/// anything else, one on an SD card, a shared library that Android keeps in several versions
/// under one name, and one only in a work profile: `pm path` answers for the main user, so the
/// folders are asked for `--user 0` too. The end line comes from the part that prints the
/// installers, so when that part is cut short, the list is too.
const APPS: &str = concat!(
    r#"pkgs=$(pm list packages -3) || echo __pb_failed; "#,
    r#"bases=$(pm list packages -3 -f --user 0) || bases=; "#,
    r#"echo "$bases" | { seen=; while IFS= read -r l; do "#,
    r#"case $l in package:/data/app/*/base.apk=?*) ;; *) continue ;; esac; "#,
    r#"p=${l##*=}; d=${l#package:}; d=${d%/base.apk=*}; "#,
    r#"case ${d##*/} in "$p"-*) ;; *) continue ;; esac; "#,
    r#"set -- "$d"/*.apk; for a in "$d/base.apk" "$@"; do [ -f "$a" ] || continue 2; "#,
    r#"case $a in "$d"/base.apk|"$d"/split_*.apk) ;; *) continue 2 ;; esac; done; "#,
    r#"s=$(stat -c "%s %Y $p %n" "$@") || continue; echo "$s"; seen="$seen<$p>"; done; "#,
    r#"for p in $(echo "$pkgs" | cut -d: -f2); do case $seen in *"<$p>"*) continue ;; esac; "#,
    r#"paths=$(pm path "$p") || { echo __pb_app_failed $p; continue; }; "#,
    r#"echo "$paths" | while IFS= read -r l; do a=${l#package:}; [ -n "$a" ] || continue; "#,
    r#"stat -c "%s %Y $p %n" "$a" || echo __pb_app_failed $p; done; done; echo __pb_end=0; }"#,
);

/// The start of the line `APPS` prints for an app whose `pm path` or `stat` failed.
const APP_FAILED: &str = "__pb_app_failed ";

/// One app installer file: (size, mtime, package, path on the phone).
type Apk = (u64, i64, String, String);

/// Reads what `APPS` printed: the installers, and the apps whose installers could not all be
/// listed, which have none in the list. None when the package list failed or was cut short.
fn parse_apps(out: &str) -> Option<(Vec<Apk>, BTreeSet<String>)> {
    let mut apks = Vec::new();
    let mut failed = BTreeSet::new();
    let mut ended = false;
    for line in out.lines().map(|l| l.trim_end_matches('\r')) {
        if line == "__pb_failed" {
            return None;
        }
        ended |= line.starts_with(END);
        if let Some(pkg) = line.strip_prefix(APP_FAILED) {
            // The helper this app puts on the phone is not one of the user's apps.
            if !helper::is_helper(pkg.trim()) {
                failed.insert(pkg.trim().to_string());
            }
        } else if let Some((size, mtime, rest)) = parse_stat(line)
            && let Some((pkg, path)) = rest.trim().split_once(' ')
            && !helper::is_helper(pkg)
        {
            apks.push((size, mtime, pkg.to_string(), path.to_string()));
        }
    }
    // A part of an app's set alone would make the backup hold old and new pieces mixed.
    apks.retain(|a| !failed.contains(&a.2));
    ended.then_some((apks, failed))
}

/// The problem line for apps whose installers the phone could not all list.
fn apps_unlisted(failed: &BTreeSet<String>) -> String {
    let names: Vec<&str> = failed.iter().map(String::as_str).collect();
    let (what, it) = match names.len() {
        1 => ("this app", "it keeps its copy"),
        _ => ("these apps", "they keep their copies"),
    };
    format!(
        "The phone did not list every installer file of {what}, so {it} from the last backup: {}.",
        names.join(", ")
    )
}

/// For the fuzz targets in fuzz/: reads any text as a phone's app list.
#[cfg(feature = "fuzzing")]
pub fn fuzz_apps(out: &str) {
    let _ = parse_apps(out);
}

/// The command that lists the phone's Android users. A work profile, Secure Folder or a
/// dual-app copy is another user, whose apps and files are not the main user's.
const USERS: &str = "pm list users";

/// The note of a backup on a phone with another user, such as a work profile or a dual-app copy.
const OTHER_USERS_NOTE: &str = "Apps and files in a work profile, Secure Folder, dual apps or another user were not backed up.";

/// The note of a backup with "Check file contents" on a phone that has no `sha256sum`.
const CANNOT_HASH_NOTE: &str = "This phone cannot make checksums, so file contents were not checked: files were compared by size and date only.";

/// True when `pm list users` printed a user other than the main user 0. Anything unexpected,
/// including a failed command, counts as no other user, so the check never fails a backup.
fn has_other_users(out: &str) -> bool {
    out.lines().any(|line| {
        line.trim()
            .strip_prefix("UserInfo{")
            .and_then(|rest| rest.split_once(':'))
            .and_then(|(id, _)| id.parse::<u32>().ok())
            .is_some_and(|id| id != 0)
    })
}

/// The phone's shared storage and any SD cards: (folder on the phone, folder in the backup),
/// and false when the phone did not say which SD cards it has. `ask` runs a command on the
/// phone.
fn storages(ask: &dyn Fn(&str) -> String) -> (Vec<(String, String)>, bool) {
    let mut all = vec![("/sdcard".to_string(), "files".to_string())];
    let Some(names) = storage_names(&ask(STORAGES)) else {
        return (all, false);
    };
    for vol in names {
        if !["emulated", "self"].contains(&vol.as_str()) {
            all.push((
                format!("/storage/{vol}"),
                format!("sdcard_{}", safe_name(&vol)),
            ));
        }
    }
    (all, true)
}

/// The note of a backup whose check for an SD card failed.
const NO_CARD_CHECK: &str =
    "Could not check for an SD card, so any SD card was not backed up this time.";

const NOT_MEASURED: &str =
    "The sizes on the phone could not be read. Unlock the phone and keep it unlocked.";

/// Runs commands on `phone`, refusing to start or finish one when Stop was pressed or the
/// phone went away: a reading cut short is never taken for a smaller size.
fn ask_until_stopped(phone: &dyn Device) -> impl Fn(&str) -> Result<String, String> + '_ {
    let ended = || match stopped() {
        true => Err(JobError::Stopped.into()),
        false => phone
            .interrupted()
            .map_or(Ok(()), |why| Err(String::from(why))),
    };
    move |cmd: &str| -> Result<String, String> {
        ended()?;
        let out = phone.shell(cmd).unwrap_or_default();
        ended().map(|()| out)
    }
}

/// What the phone holds, to show the size of each choice before a backup: every file as
/// (path inside its storage, size) when `files` is true, and the total size of the installed
/// apps. Without files it asks only for the apps, so no storage is listed. A reading the phone
/// did not finish is an error, never a smaller size. It runs under buttons of its own (see
/// `job::Cancel::enter`): a job that starts presses its Stop, which kills the phone command
/// running and asks nothing more, so the phone is never read twice at once.
pub fn read_sizes(phone: &dyn Device, files: bool) -> Result<(Vec<(String, u64)>, u64), String> {
    let ask = ask_until_stopped(phone);
    let mut list = Vec::new();
    if files {
        let storages_said = ask(STORAGES)?;
        let (found, checked) = storages(&|_| storages_said.clone());
        if !checked {
            return Err(NOT_MEASURED.into());
        }
        for (remote_root, _) in found {
            list.extend(measured(
                &ask(&listing_command(&remote_root))?,
                &remote_root,
            )?);
        }
    }
    let apps = parse_apps(&ask(APPS)?).ok_or(NOT_MEASURED)?;
    Ok((list, apps_size(&apps.0)))
}

/// Lists what the top of the storage at `root` holds, folders with a `/` after their name, then
/// an end line with the exit code. It asks the phone's own shell (mksh) instead of `ls`: the
/// `ls` in Android 6 is toolbox's, which knows only `l n s R d Z a F i` and fails on `ls -1Ap`
/// with "Unknown option" (<https://android.googlesource.com/platform/system/core/+/refs/tags/android-6.0.1_r81/toolbox/ls.c>).
/// `ls -aF` is no help: Android 6 prints the kind before the name and newer Androids after it.
/// `print -r --` is a mksh builtin, so no program starts per name. A name with a line break is
/// not printed, as it would split into two rows; a folder's is marked by a line that is only `/`. A storage
/// that cannot be read ends with a code other than 0, from `cd` and `[ -r . ]`.
fn tops_command(root: &str) -> String {
    format!(
        "echo; cd {} && [ -r . ] && for f in * .*; do case $f in .|..) continue ;; *$'\\n'*|*$'\\r'*) [ -d \"$f\" ] && print -r -- /; continue ;; esac; if [ -d \"$f\" ]; then print -r -- \"$f/\"; elif [ -f \"$f\" ]; then print -r -- \"$f\"; fi; done; echo {DATA_END}$?",
        sh_quote(&format!("{root}/"))
    )
}

/// The top folders of the phone, on all its storages, for the folder choice; "" stands for files
/// not in any folder, as in `Pick::folders`. It takes a moment, where [`read_sizes`] reads the
/// whole phone and can take minutes, so the folders can be chosen before their sizes are known.
pub fn read_folders(phone: &dyn Device) -> Result<FolderList, String> {
    let ask = ask_until_stopped(phone);
    let said = ask(STORAGES)?;
    let (found, checked) = storages(&|_| said.clone());
    if !checked {
        return Err(NOT_MEASURED.into());
    }
    let mut tops = BTreeSet::new();
    let mut partial = false;
    for (root, _) in &found {
        let said = ask(&tops_command(root))?;
        let names = complete(&said).ok_or(NOT_MEASURED)?;
        let mut top = Vec::new();
        for line in names
            .lines()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| !l.is_empty())
        {
            if line == "/" {
                partial = true;
            } else {
                top.push(
                    line.strip_suffix('/')
                        .map_or((line, false), |folder| (folder, true)),
                );
            }
        }
        add_tops(&mut tops, top);
    }
    Ok(FolderList {
        names: tops.into_iter().collect(),
        partial,
    })
}

/// The size of all the app installers `apks`.
fn apps_size(apks: &[Apk]) -> u64 {
    apks.iter().map(|a| a.0).sum::<Bytes>().0
}

/// The size of the files `jobs` copy.
fn jobs_size(jobs: &[Job]) -> u64 {
    jobs.iter().map(|j| j.size).sum::<Bytes>().0
}

/// What `leave_out_too_big` left out.
#[derive(Default)]
struct LeftOut {
    /// Local paths of the files left out: the run still counts them as seen, so none is taken
    /// for gone from the phone.
    paths: Vec<PathBuf>,
    /// App folders with a piece left out: the whole app is left out, like one whose installers
    /// could not all be listed.
    apps: BTreeSet<PathBuf>,
}

/// Leaves out of `jobs` the files of 4 GB or more when the backup drive is FAT32 or older FAT,
/// which cannot hold them, naming each in `problems` as not backed up. An app with a piece left
/// out is left out whole: none of its pieces is copied, its earlier copies stay, and it is named.
fn leave_out_too_big(
    jobs: &mut Vec<Job>,
    fat32: bool,
    apps: &mut HashMap<PathBuf, HashSet<String>>,
    problems: &mut Vec<String>,
) -> LeftOut {
    let mut left = LeftOut::default();
    if !fat32 {
        return left;
    }
    let app_dir = |job: &Job| {
        let plain = plain_path(&job.local);
        plain
            .parent()
            .filter(|dir| apps.contains_key(*dir))
            .map(Path::to_path_buf)
    };
    jobs.retain(|j| {
        if j.size <= FAT32_MOST {
            return true;
        }
        problems.push(too_big_for_fat32(&j.remote));
        left.paths.push(j.local.clone());
        if let Some(dir) = app_dir(j) {
            left.apps.insert(dir);
        }
        false
    });
    if left.apps.is_empty() {
        return left;
    }
    // The app's other pieces go too, so no part of its new set is copied over the old one.
    jobs.retain(|j| {
        let dir = app_dir(j);
        if dir.as_ref().is_some_and(|d| left.apps.contains(d)) {
            left.paths.push(j.local.clone());
            false
        } else {
            true
        }
    });
    for dir in &left.apps {
        if let Some(name) = dir.file_name() {
            problems.push(app_too_big_for_fat32(&name.to_string_lossy()));
        }
        apps.remove(dir);
    }
    left
}

/// The files this run saw, as paths in the backup: the ones it listed, the piece lists it
/// kept, and the ones it left out. A left-out file keeps its old copy under either name, so
/// both the sealed and the plain name count as seen.
fn seen_paths(
    listed: Vec<PathBuf>,
    kept_lists: Vec<PathBuf>,
    left_out: Vec<PathBuf>,
) -> HashSet<PathBuf> {
    listed
        .into_iter()
        .chain(kept_lists)
        .chain(left_out.into_iter().flat_map(|p| {
            let plain = plain_path(&p);
            [p, plain]
        }))
        .collect()
}

/// The room the copies of `jobs` take on the backup drive: each file's size, plus the old copies
/// history keeps of each one it replaces on a drive without hard links (FAT, exFAT), where each
/// copy is made by copying the whole file.
fn room_needed(jobs: &[Job], stamp: impl Fn(&Path) -> Option<Stamp>, fat: bool) -> u64 {
    let kept = jobs
        .iter()
        .filter_map(|j| kept_bytes(stamp(&j.local), fat))
        .fold(0u64, u64::saturating_add);
    jobs_size(jobs).saturating_add(kept)
}

/// The files of one storage's listing, as (path inside it, size). A listing the phone did not
/// finish, or finished with a folder it could not read, would give too small a size, so it is
/// an error.
fn measured(printed: &str, remote_root: &str) -> Result<Vec<(String, u64)>, String> {
    let list = parse_listing(printed)
        .filter(|l| l.complete)
        .ok_or(NOT_MEASURED)?;
    Ok(list
        .rows
        .into_iter()
        .filter_map(|(size, _, path)| Some((under(&path, remote_root)?.to_string(), size)))
        .collect())
}

const NOT_PULLED: &str =
    "The phone did not send the file. Keep the phone plugged in and unlocked, then try again.";

/// Copies one file of the phone's, as `read_sizes` named it (a path inside its storage), to the
/// file `to`: from the phone's own storage, or else from the SD card that has it. Turning `stop`
/// true ends the copy and removes what came. Err in words for the user, or `JobError::Stopped` in words.
pub fn pull_one(
    serial: &str,
    rel: &str,
    to: &Path,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<(), String> {
    let ask = |cmd: &str| {
        logged_for(
            adb().args(["-s", serial, "shell", cmd]),
            Duration::from_secs(60),
        )
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
    };
    let (roots, _) = storages(&ask);
    let remotes: Vec<String> = roots
        .into_iter()
        .map(|(root, _)| format!("{root}/{rel}"))
        .collect();
    pull_from_first(&remotes, to, stop, STALL, |remote| {
        unattended(adb().args(["-s", serial, "pull", "-a", remote]).arg(to)).spawn()
    })
}

/// `c` with nothing to read and nowhere to write, as every adb run the app starts: it can never
/// wait on input or fill a pipe nobody reads.
fn unattended(c: &mut std::process::Command) -> &mut std::process::Command {
    use std::process::Stdio;
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

/// How long a copy from the phone may go without one more byte coming before it is given up:
/// the phone was unplugged or stopped answering.
const STALL: Duration = Duration::from_secs(60);

/// Runs the copy `start` makes of each of `remotes` in turn until one brings the file `to`,
/// watching `stop` meanwhile. A copy that brings nothing more for `stall` is ended.
fn pull_from_first(
    remotes: &[String],
    to: &Path,
    stop: &std::sync::atomic::AtomicBool,
    stall: Duration,
    start: impl Fn(&str) -> std::io::Result<std::process::Child>,
) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    // Ends the copy and removes what came of it.
    let end = |copy: &mut std::process::Child| {
        let _ = copy.kill();
        let _ = copy.wait();
        let _ = fs::remove_file(to);
    };
    for remote in remotes {
        let mut copy = start(remote).map_err(|e| format!("adb could not start: {e}"))?;
        let mut came = (None, std::time::Instant::now());
        loop {
            if stop.load(Ordering::Relaxed) {
                end(&mut copy);
                return Err(JobError::Stopped.into());
            }
            let size = fs::metadata(to).ok().map(|m| m.len());
            if size != came.0 {
                came = (size, std::time::Instant::now());
            }
            match copy.try_wait() {
                Ok(Some(ended)) if ended.success() && to.is_file() => return Ok(()),
                // Not on this storage: a part copied is not kept, and the next one is tried.
                Ok(Some(_)) => {
                    let _ = fs::remove_file(to);
                    break;
                }
                Ok(None) if came.1.elapsed() >= stall => {
                    end(&mut copy);
                    return Err(NOT_PULLED.into());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => {
                    end(&mut copy);
                    return Err(e.to_string());
                }
            }
        }
    }
    Err(NOT_PULLED.into())
}

/// The note for a phone file whose name on this computer is not one a backup can hold. The
/// names given out make that impossible; the note is there so such a file is never lost
/// without a word.
pub(crate) fn not_saved_here(name: &str) -> String {
    format!("{name} was not backed up because its name cannot be saved on this computer.")
}

const UNREADABLE: &str = "The phone's files could not be read. Unlock the phone and keep it unlocked, then press Try again.";
const PARTLY_READ: &str = "Some folders on the phone could not be read, so this backup may be missing files from them. Unlock the phone and back up again to try them again.";
const NO_SERIAL: &str = "The phone did not give its serial number, which names its backup folder. Check that it is unlocked, then press Try again, or connect it with a USB cable.";

/// The file at the top of a phone's backup folder that names the phone it holds, by its
/// Android ID.
pub const PHONE_ID: &str = "phone-id.txt";

/// The name of the phone's backup folder: model and serial number. Over Wi-Fi the adb serial is
/// an address that changes, so it never stands in for the phone's own serial number.
pub(crate) fn backup_folder_of(
    phone: &dyn Device,
    id: &str,
    model: &str,
) -> Result<String, String> {
    if id == phone.serial() && is_wifi(phone.serial()) {
        return Err(NO_SERIAL.into());
    }
    Ok(safe_name(&format!("{model}_{id}")))
}

/// What [`next_folder_state`] found: a folder there already, none yet, or a folder in doubt.
pub(crate) enum NextFolder {
    Found(PathBuf),
    None,
    Unsure(PathBuf),
}

/// The backup folder in `dest` that the next backup of `phone`, of model `model`, goes to, when
/// it is there already: None before the phone's first backup there, or while a folder is in
/// doubt. It is chosen the way a backup chooses it, and nothing is written.
pub fn next_folder(
    phone: &dyn Device,
    model: &str,
    dest: &Path,
) -> Result<Option<PathBuf>, String> {
    Ok(match next_folder_state(phone, model, dest)? {
        NextFolder::Found(root) => Some(root),
        NextFolder::None | NextFolder::Unsure(_) => None,
    })
}

/// [`next_folder`], keeping apart a folder in doubt that must be asked about.
pub(crate) fn next_folder_state(
    phone: &dyn Device,
    model: &str,
    dest: &Path,
) -> Result<NextFolder, String> {
    let id = phone.id();
    let name = backup_folder_of(phone, &id, model)?;
    let on_phone = phone.tag()?;
    let chosen = tag::choose(
        dest,
        &name,
        model,
        on_phone.as_deref(),
        phone.android_id().as_deref(),
        shared_serial(&id),
        &[],
    )?;
    Ok(match chosen {
        tag::Chosen::Folder(chosen) => {
            if crate::disk::is_plain_dir(&chosen.root) {
                NextFolder::Found(chosen.root)
            } else {
                NextFolder::None
            }
        }
        tag::Chosen::Ask(folder) => NextFolder::Unsure(folder),
    })
}

/// Saves the phone's Android ID `id` in its backup folder `root`, unless it is there already.
fn mark(root: &Path, id: &str) -> std::io::Result<()> {
    tag::mark_file(root, &BackupRel::fixed(PHONE_ID), &format!("{id}\n"))
}

/// Adds `size` bytes to tile `k` of `tiles` (photos, videos, music, documents, other files,
/// apps). A size too large to add leaves the tile at the largest number.
fn add_to_tile(tiles: &mut [u64; 6], k: usize, size: u64) {
    if let Some(tile) = tiles.get_mut(k) {
        *tile = tile.saturating_add(size);
    }
}

pub fn adb_backup(
    phone: &dyn Device,
    model: &str,
    dest: &Path,
    pick: Pick,
    report: &dyn Fn(Msg),
) -> Result<Summary, String> {
    adb_backup_run(phone, model, dest, pick, report).map(|(s, _)| s)
}

/// [`adb_backup`] carrying the user's answers about folders in this job.
pub fn adb_backup_answers(
    phone: &dyn Device,
    model: &str,
    dest: &Path,
    pick: Pick,
    answers: &[tag::FolderAnswer],
    report: &dyn Fn(Msg),
) -> Result<Summary, String> {
    adb_backup_run_answers(phone, model, dest, pick, answers, report).map(|(s, _)| s)
}

/// The message when a new folder for a shared serial number cannot be made because the phone
/// did not take Phone Backup's ID file.
const NEW_FOLDER_NEEDS_ID: &str = "The phone did not take Phone Backup's ID file, so Phone Backup did not start a new folder for it: another phone with the same model and serial number could share the folder. Keep USB debugging on, unlock the phone, and back up again.";

/// What a backup plans to copy, from the phone's lists.
#[derive(Default)]
struct Plan {
    /// Every picked file and app installer, with its path in the backup.
    jobs: Vec<Job>,
    /// Backup folders (such as "files" and "apps") whose list on the phone was complete: only
    /// those can tell what the phone no longer has.
    whole: Vec<String>,
    /// Each app folder in the backup, with the installer names the phone listed for it.
    apps: HashMap<PathBuf, HashSet<String>>,
    /// Parts of the phone that could not be read, so were not backed up this time.
    problems: Vec<String>,
}

/// `adb_backup`, plus the files and app installers this run covered. The backup folder keeps
/// everything from earlier runs too, so a transfer restores only this list.
pub fn adb_backup_run(
    phone: &dyn Device,
    model: &str,
    dest: &Path,
    pick: Pick,
    report: &dyn Fn(Msg),
) -> Result<(Summary, HashSet<PathBuf>), String> {
    adb_backup_run_answers(phone, model, dest, pick, &[], report)
}

/// [`adb_backup_run`] carrying the user's answers about folders in this job.
pub fn adb_backup_run_answers(
    phone: &dyn Device,
    model: &str,
    dest: &Path,
    pick: Pick,
    answers: &[tag::FolderAnswer],
    report: &dyn Fn(Msg),
) -> Result<(Summary, HashSet<PathBuf>), String> {
    let prepared = prepare_backup(phone, model, dest, answers, report)?;
    adb_backup_prepared(phone, model, dest, pick, prepared, report)
}

/// What a backup found before changing anything on the phone: its folder, the phone's Android
/// ID and whether a new folder beside another phone's must hold the ID file first.
pub struct PreparedBackup {
    id: String,
    name: String,
    android_id: Option<String>,
    chosen: tag::Folder,
    held_early: bool,
}

impl PreparedBackup {
    /// The phone's own serial number as it gave it.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The phone's Android ID when it gave one.
    pub fn android_id(&self) -> Option<&str> {
        self.android_id.as_deref()
    }
}

/// Finds the folder of the backup of `phone` first, asking the user about a folder in doubt and
/// asking the phone its identity once. Nothing is written.
pub fn prepare_backup(
    phone: &dyn Device,
    model: &str,
    dest: &Path,
    answers: &[tag::FolderAnswer],
    report: &dyn Fn(Msg),
) -> Result<PreparedBackup, String> {
    if !phone.connected() {
        return Err(JobError::Disconnected.into());
    }
    let at = pause_mark();
    let id = phone.id();
    let name = backup_folder_of(phone, &id, model)?;
    let android_id = phone.android_id();
    let on_phone = phone
        .tag()
        .map_err(|e| phone.interrupted().map_or(e, String::from))?;
    watch_phone_known(phone, id.clone(), android_id.clone(), on_phone.clone(), at);
    let shared = shared_serial(&id);
    let (chosen, declined) = choose_folder(
        dest,
        &name,
        &FolderPhone {
            key: phone.serial(),
            model,
            mtp: false,
            android_id: android_id.as_deref(),
            on_phone: on_phone.as_deref(),
        },
        shared,
        answers,
        report,
    )?;
    // Beside a folder the user said is another phone's, a new one must hold what tells the two
    // apart, or the next backup would have to ask about both.
    let held_early = declined && chosen.to_phone && android_id.is_none() && !chosen.root.exists();
    Ok(PreparedBackup {
        id,
        name,
        android_id,
        chosen,
        held_early,
    })
}

/// [`adb_backup_run_answers`] with the folder [`prepare_backup`] found, asking the phone nothing
/// again.
pub fn adb_backup_prepared(
    phone: &dyn Device,
    model: &str,
    dest: &Path,
    mut pick: Pick,
    prepared: PreparedBackup,
    report: &dyn Fn(Msg),
) -> Result<(Summary, HashSet<PathBuf>), String> {
    // With no type ticked no file is wanted, so none is looked for. Only for this run: the user's
    // own choices stay as they are.
    pick.files = pick.saves_files();
    let PreparedBackup {
        name,
        android_id,
        chosen,
        held_early,
        ..
    } = prepared;
    let status = |s: String| report(Msg::Status(s));
    let root = chosen.root;
    if held_early {
        if let Some(why) = hold_phone(phone) {
            return Err(why.into());
        }
        if phone.put_tag(&chosen.tag).is_err() {
            return Err(NEW_FOLDER_NEEDS_ID.into());
        }
        phone_tag_written(phone, &chosen.tag);
    }
    let _only_run = lock_folder(&root, report)?;
    let cannot = |what: &str, e: std::io::Error| {
        format!(
            "Cannot use {what} in {}: {e}. Close any program using it, then press Try again.",
            root.display()
        )
    };
    // A folder no phone has marked yet: new, or from before phones were marked.
    let unmarked = !root.at(&BackupRel::fixed(PHONE_TAG)).exists()
        && !root.at(&BackupRel::fixed(PHONE_ID)).exists();
    // Both lists are rewritten by this run; one that cannot be read must not be replaced.
    status(CHECKING_HERE.into());
    let (renamed_before, renamed_bad) =
        load_renamed_counted(&root).map_err(|e| cannot(RENAMED, e))?;
    let sum_file = load_sum_file(&root).map_err(|e| cannot(CHECKSUMS, e))?;
    let damaged = sum_file.damage_note();
    let changed = sum_file.changed_note();
    let sums_damaged = damaged.is_some();
    let mut sums_before = sum_file.sums;
    // Left by a backup that crashed; only this app writes there.
    remove_stale_pulling(&root);
    // Copies this run replaces go to history/<run>; dropped on any early return, it still
    // saves what it moved.
    let mut rec = Recorder::start_with_sums(&root, "USB or Wi-Fi", sums_before.clone())
        .map_err(|e| cannot(&format!("{CHECKSUMS} or history"), e))?;
    let (mut gaps, mut notes) = (Vec::new(), Vec::new());
    if unmarked && BackupRel::new(&name).is_none_or(|own| root != dest.at(&own)) {
        notes.push(tag::another_phone(&name, &root));
    }
    if let Some(id) = &android_id {
        mark(&root, id).map_err(|e| cannot(PHONE_ID, e))?;
    }
    // The folder takes the ID only once the phone holds it: an ID only the folder holds would
    // keep the phone out of it.
    let wrote_tag = !held_early && chosen.to_phone;
    if wrote_tag && let Some(why) = hold_phone(phone) {
        return Err(why.into());
    }
    let held = held_early || !chosen.to_phone || phone.put_tag(&chosen.tag).is_ok();
    if wrote_tag && held {
        phone_tag_written(phone, &chosen.tag);
    }
    if chosen.to_phone {
        notes.push(
            if held {
                tag::SAVED_ON_PHONE
            } else {
                tag::NOT_ON_PHONE
            }
            .into(),
        );
    }
    if held {
        tag::mark(&root, &chosen.tag, model).map_err(|e| cannot(PHONE_TAG, e))?;
    }
    // The one walk of the backup also removes the copies other runs left half written. A backup
    // of personal data alone writes only in data/, so it walks only that.
    let counted = |n| status(checked_here(n));
    let (disk, left) = if pick.files || pick.apps {
        Disk::read_and_clean(&root, &counted)
    } else {
        Disk::read_and_clean_data(&root, &counted)
    };
    let stale = stale_staging_note(&left);
    let saved = disk.plain_rels(&root);
    let dirs = disk.dir_rels(&root);
    let mut names = Names::new(renamed_before, saved.iter().map(String::as_str));
    names.on_case_blind_drive(crate::disk::ignores_case(&root));
    names.seed_folders(dirs.iter().map(String::as_str));
    let mut sums_dirty = normalize_sums(&root, &disk, &mut sums_before);
    rec.normalize_sums(&root, &disk);

    // Personal data comes first and its checksums are saved at once, so contacts, calls,
    // messages and calendar are safe even if the long file part stalls or the phone locks.
    let (mut sums_before, mut sums_damaged) = (sums_before, sums_damaged);
    let mut unread = 0;
    let mut data = if pick.saves_personal() {
        let (data, sums, n, dirty) = personal_first(
            phone,
            &root,
            (sums_before, sums_damaged, sums_dirty),
            &disk,
            &rec,
            (pick.personal, pick.keep_helper),
            report,
        )?;
        (sums_before, sums_damaged, unread, sums_dirty) = (sums, false, n, dirty);
        data
    } else {
        Personal::default()
    };
    let _refresh = crate::job::RefreshPhone(phone);
    let with_unread = |e: String| format!("{e}{}", unread_note(unread));

    let mut plan = Plan::default();
    if pick.files {
        // Shared storage (photos, videos, downloads, documents, app media) plus any SD cards.
        let (found, checked) = storages(&|cmd| phone.shell(cmd).unwrap_or_default());
        if !checked {
            plan.problems.push(NO_CARD_CHECK.into());
        }
        let reading = format!("Reading the file list on {model}…");
        let found_so_far = |n: usize| status(format!("{reading} {} found", words::files(n)));
        // Files listed in the storages before this one, and the step last said.
        let (before, told) = (Cell::new(0usize), Cell::new(0usize));
        for (remote_root, top) in found {
            status(reading.clone());
            let on_lines = |lines: usize| {
                let n = before.get().saturating_add(lines);
                // Rounded down: the lines hold a few that are not files.
                if n / COUNT_EVERY > told.get() {
                    told.set(n / COUNT_EVERY);
                    found_so_far(told.get().saturating_mul(COUNT_EVERY));
                }
            };
            let listed = plan_storage(
                phone,
                &root,
                (&remote_root, &top),
                &pick,
                &mut names,
                &mut plan,
                &on_lines,
            )
            .map_err(&with_unread)?;
            before.set(before.get().saturating_add(listed));
            found_so_far(before.get());
        }
    }
    if pick.apps {
        // Installers of apps the user installed (base + split APKs). App private data is not
        // readable without root on Android 12+, so this restores the apps, not their logins.
        status("Reading the list of installed apps…".into());
        match parse_apps(&phone.shell(APPS).unwrap_or_default()) {
            Some(apks) => plan_apps(&root, apks, &mut plan),
            None => {
                if let Some(why) = phone.interrupted() {
                    return Err(with_unread(why.into()));
                }
                plan.problems.push(
                    "The phone did not list its apps, so apps were not backed up this time.".into(),
                );
            }
        }
    }
    if stopped() {
        return Err(with_unread(JobError::Stopped.into()));
    }
    if !phone.connected() {
        return Err(with_unread(JobError::Disconnected.into()));
    }
    // Another Android user, such as a work profile or a dual-app copy, is not read: say so.
    // A failed check is ignored, never an error.
    if (pick.files || pick.apps) && has_other_users(&phone.shell(USERS).unwrap_or_default()) {
        gaps.push(OTHER_USERS_NOTE.into());
    }
    // Names changed for Windows go back to the phone under their real names; see saved_files.
    save_renamed(&root, &names.renamed()).map_err(|e| with_unread(cannot(RENAMED, e)))?;

    let Plan {
        mut jobs,
        mut whole,
        mut apps,
        mut problems,
    } = plan;
    problems.extend(damaged);
    problems.extend(changed);
    problems.extend(renamed_damage_note(renamed_bad));
    problems.extend(stale);
    // With scope "all", files are kept sealed as X.pbenc; the names above stay the plain ones.
    for j in &mut jobs {
        if rec.seal_for(&j.local).is_some() {
            j.local = crypt::sealed_path(&j.local);
        }
    }
    // A FAT32 drive holds no file of 4 GB or more: those are left out, named, before any copy
    // is planned, so none fails at copy time with a raw Windows error.
    let left_out = leave_out_too_big(&mut jobs, disk.fat32, &mut apps, &mut problems);
    if !left_out.apps.is_empty() {
        // Like an app whose installers the phone could not all list: its old copies are kept.
        whole.retain(|top| top != "apps");
    }
    let seal = rec
        .seal_for(&root.at(&BackupRel::fixed("files/x")))
        .cloned();
    let pieces = app_pieces(&jobs, &apps);
    let files = jobs.len();
    // Every file this run looked at, copied or already there.
    let listed: Vec<PathBuf> = jobs.iter().map(|j| j.local.clone()).collect();
    let (changed, cannot_hash) = if pick.check_contents {
        status(format!("Checking file contents on {model}…"));
        changed_inside(phone, &jobs, &disk, report).map_err(&with_unread)?
    } else {
        (HashSet::new(), false)
    };
    if cannot_hash {
        notes.push(CANNOT_HASH_NOTE.into());
    }
    jobs.retain(|j| changed.contains(&j.remote) || disk.needs_copy(j));
    let needed = room_needed(&jobs, |p| disk.stamp(p), disk.fat);
    // The drive the backup folder is on, which may be another one than `dest`'s when the
    // folder is a link to it.
    if let Some(free) = free_on(&root)
        && !fits(needed, Some(free))
    {
        return Err(with_unread(format!(
            "Not enough space on this computer: the backup needs {} more, but only {} is free. Free up space or choose another folder.",
            size(needed),
            size(free)
        )));
    }
    let existed = |p: &Path| disk.files.contains_key(p) || (!disk.complete && p.exists());
    let mut copy = copy_files(
        phone,
        (&root, unread),
        jobs,
        (sums_before, sums_damaged),
        sums_dirty,
        &existed,
        &rec,
        seal.as_ref(),
        report,
    )?;
    if let Some(why) = phone.interrupted() {
        let saved = copy.save_sums(&root, &[], unread, report);
        return Err(format!("{why}{saved}"));
    }
    let arrived: HashSet<&PathBuf> = copy.arrived.iter().map(|j| &j.local).collect();
    let failed: HashSet<PathBuf> = copy
        .tried
        .iter()
        .filter(|p| !arrived.contains(p))
        .cloned()
        .collect();
    let failed: HashSet<&PathBuf> = failed.iter().collect();
    // An app update can drop a split installer; an old one left beside the new ones would make
    // the restore install a mix of versions. An app whose new pieces did not all arrive keeps
    // its older set whole instead.
    let stale = stale_apks(disk.files.keys(), &apps, &failed);
    let lists_to_save = piece_lists(&pieces, &failed);
    // What changes below loses its sum first, as the copies did, so a crash before the sums
    // are saved leaves no old sum beside a changed file; what is left as it was gets it back.
    let mut changing = stale.clone();
    for (path, _) in &lists_to_save {
        changing.push(path.clone());
        changing.push(crypt::sealed_path(path));
    }
    let mut held = Held::default();
    copy.drop_sums(&root, &changing, &mut held)
        .map_err(|e| with_unread(format!("Cannot write in {}: {e}", root.display())))?;
    problems.extend(move_stale(&rec, &stale));
    // An app whose new pieces did not all arrive keeps its older list too, sealed or not: still
    // there, not gone.
    let kept_lists: Vec<PathBuf> = pieces
        .keys()
        .filter(|dir| failed.iter().any(|f| f.parent() == Some(dir.as_path())))
        .map(|dir| dir.at(&BackupRel::fixed(PIECES)))
        .flat_map(|list| [crypt::sealed_path(&list), list])
        .collect();
    let mut lists = Vec::new();
    for (path, text) in lists_to_save {
        match keep_data(&rec, &path, &text) {
            Ok(saved) => lists.push(saved),
            Err(e) => problems.push(format!(
                "The list of pieces in {} could not be saved ({e}), so a restore cannot check that app is whole.",
                path.parent().unwrap_or(&root).display()
            )),
        }
    }
    let mut ran: HashSet<PathBuf> = listed
        .iter()
        .filter(|p| !failed.contains(p))
        .cloned()
        .collect();

    gaps.extend(data.gaps);
    let written = lists.clone();
    copy.give_back_sums(held, &written);
    ran.extend(data.written.iter().cloned());
    let mut listed = listed;
    listed.extend(lists);
    let known = listed.clone();
    status("Saving checksums…".into());
    let saved_sums = save_end_sums(
        &mut copy,
        &root,
        (&written, &known),
        (&disk, &rec),
        unread,
        &mut problems,
        report,
    )?;
    // Only a run that looked at everything can tell what the phone no longer has.
    let tops: Vec<String> = whole
        .into_iter()
        .filter(|top| top == "apps" || pick.limits().is_empty())
        .collect();
    // Only for the run's record: sums that cannot be read note nothing as gone.
    let sums = saved_or_read(&saved_sums, &root);
    let everything = seen_paths(listed, kept_lists, left_out.paths);
    rec.gone(gone_from(&root, &sums, &tops, &everything));
    problems.extend(rec.finish());

    // The backup is done: the notice closes and the helper leaves the phone, unless the user
    // keeps it there between backups.
    if let Some(mut helper) = data.helper.take() {
        if !pick.keep_helper {
            status(helper::REMOVING.into());
        }
        // Refresh the cached answer first: the helper only has a serial.
        let _ = crate::job::same_phone_now(phone);
        notes.extend(helper.remove());
    }
    let copied: Vec<PathBuf> = copy.arrived.iter().map(|j| j.local.clone()).collect();
    let mut s = Summary {
        name: model.to_string(),
        root,
        files,
        copied: copied.len(),
        errors: copy.errors,
        data: data.saved,
        gaps,
        notes,
        problems,
        full: true,
        pick,
        report_saved: true,
    };
    // Checksums that were not saved give no true total.
    let held = saved_sums.map(|sums| held_files(&sums));
    write_report(&mut s, &copied, held);
    Ok((s, ran))
}

/// The phone paths of the `jobs` the quick check would skip (same size and time) whose
/// contents differ from the backup's: the phone hashes them in batches and each SHA-256 is
/// compared with that of the copy on this computer. A file the phone gave no sum for, or whose
/// copy cannot be read, counts as changed. The second value is true, with nothing checked,
/// when the phone cannot make checksums; it is false when the check ran or there was nothing
/// to check.
/// Err when Stop was pressed or the phone went away meanwhile.
fn changed_inside(
    phone: &dyn Device,
    jobs: &[Job],
    disk: &Disk,
    report: &dyn Fn(Msg),
) -> Result<(HashSet<String>, bool), String> {
    let same: Vec<&Job> = jobs.iter().filter(|j| !disk.needs_copy(j)).collect();
    if same.is_empty() {
        return Ok((HashSet::new(), false));
    }
    // A phone without sha256sum cannot check contents: ask once, so its files are not hashed
    // in vain and the backup says that size and date were all it could compare.
    if !phone.can_hash() {
        if let Some(why) = phone.interrupted() {
            return Err(why.into());
        }
        return Ok((HashSet::new(), true));
    }
    let paths: Vec<&str> = same.iter().map(|j| j.remote.as_str()).collect();
    let checked = |done: usize, total: usize, now: String| {
        if total > 0 {
            report(Msg::Checking { done, total, now });
        }
    };
    // Each line runs until it ends, unless Stop or an unplug ends it first.
    let hashed = std::cell::Cell::new(0usize);
    let out = crate::phone::each("sha256sum", &paths, |line| match phone.interrupted() {
        Some(_) => None,
        None => {
            let out = phone.shell(line).ok()?;
            // One line for each file the phone hashed.
            hashed.set(
                hashed
                    .get()
                    .saturating_add(out.lines().count())
                    .min(paths.len()),
            );
            checked(hashed.get(), paths.len(), String::new());
            Some(out)
        }
    });
    if let Some(why) = phone.interrupted() {
        return Err(why.into());
    }
    let on_phone = phone_sums(&out);
    // With no phone sum a file is copied anyway, so its copy is not read.
    let (asked, unsure): (Vec<&Job>, Vec<&Job>) = same
        .into_iter()
        .partition(|j| on_phone.contains_key(j.remote.as_str()));
    let mut changed: HashSet<String> = unsure.iter().map(|j| j.remote.clone()).collect();
    let mut shown = usize::MAX;
    // The copies on this computer are read a few at a time; None for those Stop left unread.
    let ours = par_map(
        &asked,
        |j| (!stopped()).then(|| backup_sum(&j.local)),
        &mut |n| {
            if n != shown {
                shown = n;
                // At the end, the last one read.
                let now = asked.get(n).or(asked.last());
                let now = now.map(|j| j.local.display().to_string());
                checked(n, asked.len(), now.unwrap_or_default());
            }
        },
    );
    if stopped() {
        return Err(JobError::Stopped.into());
    }
    for (j, ours) in asked.iter().zip(ours) {
        let theirs = on_phone.get(j.remote.as_str()).copied();
        if contents_differ(theirs, ours.flatten().as_deref()) {
            changed.insert(j.remote.clone());
        }
    }
    Ok((changed, false))
}

/// Lists one storage of the phone, its folder there and in the backup, and plans its picked
/// files, telling `on_lines` how many lines the listing printed so far. Every listed file is
/// named, picked or not, so each keeps its path in the backup whatever is picked. Returns how
/// many files the listing held.
fn plan_storage(
    phone: &dyn Device,
    root: &Path,
    (remote_root, top): (&str, &str),
    pick: &Pick,
    names: &mut Names,
    plan: &mut Plan,
    on_lines: &dyn Fn(usize),
) -> Result<usize, String> {
    let list = match listing(phone, remote_root, on_lines) {
        Some(list) if !list.rows.is_empty() || list.complete => list,
        _ => {
            if let Some(why) = phone.interrupted() {
                return Err(why.into());
            }
            if top == "files" {
                return Err(UNREADABLE.into());
            }
            plan.problems.push(format!(
                "The SD card {} could not be read, so its files were not backed up this time.",
                remote_root.trim_start_matches("/storage/")
            ));
            return Ok(0);
        }
    };
    if list.complete {
        plan.whole.push(top.to_string());
    } else if !plan.problems.iter().any(|n| n == PARTLY_READ) {
        plan.problems.push(PARTLY_READ.into());
    }
    plan.problems
        .extend(list.broken_names.iter().map(|n| not_backed_up(n)));
    let mut rows = list.rows;
    let listed = rows.len();
    let count = name_count(root);
    // The same order on every run, so new clashes are numbered the same way.
    rows.sort_by(|a, b| a.2.cmp(&b.2));
    // A file sorted before a folder that gets its name on Windows must not take that name, nor
    // the saved copy of a file after it whose name differs only in letter case.
    for (_, _, path) in &rows {
        if let Some(rel) = under(path, remote_root) {
            names.hold_folders(&natural_on(top, rel, count));
            names.hold_own(&format!("{top}/{rel}"));
            names.hold_remote(path);
        }
    }
    for (size, mtime, path) in rows {
        let Some(rel) = under(&path, remote_root) else {
            continue;
        };
        let local = names.claim(&path, &format!("{top}/{rel}"), &natural_on(top, rel, count));
        let Some(local) = BackupRel::new(&local) else {
            plan.problems.push(not_saved_here(&path));
            continue;
        };
        if pick.wants(rel, size) {
            plan.jobs.push(Job {
                local: root.at(&local),
                remote: path,
                size,
                mtime,
            });
        }
    }
    Ok(listed)
}

/// Plans the app installers: each app's files go to `apps/<package>/`. The apps that `failed`
/// to list are left as they are, so the app list counts as whole only without them.
fn plan_apps(root: &Path, (mut apks, failed): (Vec<Apk>, BTreeSet<String>), plan: &mut Plan) {
    apks.sort_by(|a, b| a.3.cmp(&b.3));
    let mut seen = HashSet::new();
    for (size, mtime, pkg, path) in apks {
        let name = path.rsplit('/').next().unwrap_or(&path);
        let (Some(folder), Some(file)) = (
            BackupRel::new(&safe_name(&pkg)),
            BackupRel::new(&file_name(name)),
        ) else {
            plan.problems.push(not_saved_here(&path));
            continue;
        };
        let dir = root.at(&BackupRel::fixed("apps").child(&folder));
        let local = unclashed(&mut seen, &dir.at(&file));
        if let Some(n) = local.file_name() {
            plan.apps
                .entry(dir)
                .or_default()
                .insert(n.to_string_lossy().to_lowercase());
        }
        plan.jobs.push(Job {
            remote: path,
            size,
            mtime,
            local,
        });
    }
    if failed.is_empty() {
        plan.whole.push("apps".into());
    } else {
        plan.problems.push(apps_unlisted(&failed));
    }
}

/// Installers in the app folders of `listed` (folder to the names the phone listed, lower case)
/// that the phone no longer lists for that app, among the backup's `files`. A folder holding a
/// piece that `failed` to copy is left as it is.
fn stale_apks<'a>(
    files: impl Iterator<Item = &'a PathBuf>,
    listed: &HashMap<PathBuf, HashSet<String>>,
    failed: &HashSet<&PathBuf>,
) -> Vec<PathBuf> {
    let broken: HashSet<&Path> = failed.iter().filter_map(|p| p.parent()).collect();
    files
        .filter(|f| f.parent().is_none_or(|dir| !broken.contains(dir)))
        .filter(|f| {
            let name = plain_path(f)
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            name.ends_with(".apk")
                && f.parent()
                    .and_then(|dir| listed.get(dir))
                    .is_some_and(|names| !names.contains(&name))
        })
        .cloned()
        .collect()
}

/// Moves the `stale` installers into history; a problem line for each one that could not be.
fn move_stale(rec: &Recorder, stale: &[PathBuf]) -> Vec<String> {
    stale
        .iter()
        .filter_map(|old| {
            rec.move_old(old).err().map(|e| {
                format!(
                    "An old piece of an app, {}, could not be moved into history ({e}), so a restore may install it with the newer pieces.",
                    old.display()
                )
            })
        })
        .collect()
}

/// The name of the list of an app's pieces, in its folder under `apps`.
pub(crate) const PIECES: &str = "pieces.txt";

/// True for the path in a backup (with `/`) of an app's piece list, sealed or not.
pub(crate) fn is_piece_list(rel: &str) -> bool {
    let rel = plain_rel(rel);
    let mut parts = rel.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some("apps"), Some(_), Some(PIECES), None)
    )
}

/// Each app folder of `apps` with the pieces the phone listed for it: (name in the backup, size),
/// from every planned job, copied this run or not.
fn app_pieces(
    jobs: &[Job],
    apps: &HashMap<PathBuf, HashSet<String>>,
) -> BTreeMap<PathBuf, Vec<(String, u64)>> {
    let mut pieces: BTreeMap<PathBuf, Vec<(String, u64)>> = BTreeMap::new();
    for j in jobs {
        let plain = plain_path(&j.local);
        if let (Some(dir), Some(name)) = (j.local.parent(), plain.file_name())
            && apps.contains_key(dir)
        {
            let name = name.to_string_lossy().into_owned();
            pieces
                .entry(dir.to_path_buf())
                .or_default()
                .push((name, j.size));
        }
    }
    pieces
}

/// The piece lists to save: `<folder>/pieces.txt` with one "name<TAB>size" line per piece, for
/// each app none of whose pieces `failed`, so a list only ever names a whole set.
fn piece_lists(
    pieces: &BTreeMap<PathBuf, Vec<(String, u64)>>,
    failed: &HashSet<&PathBuf>,
) -> Vec<(PathBuf, String)> {
    pieces
        .iter()
        .filter(|(dir, _)| !failed.iter().any(|f| f.parent() == Some(dir.as_path())))
        .map(|(dir, list)| {
            let mut list = list.clone();
            list.sort();
            let text = list
                .iter()
                .map(|(n, size)| format!("{n}\t{size}\n"))
                .collect();
            (dir.at(&BackupRel::fixed(PIECES)), text)
        })
        .collect()
}

/// A note for files left without checksums, empty when there are none.
fn unread_note(unread: usize) -> String {
    if unread > 0 {
        format!(" {}", unhashed(unread))
    } else {
        String::new()
    }
}

/// A note for what saving sums after a stop left out, empty when all were saved.
fn sums_save_note(saved: std::io::Result<usize>) -> String {
    match saved {
        Ok(n) => unread_note(n),
        Err(e) => format!(" {}", sums_lost(&e)),
    }
}

/// What the copy step did, and the sums it knows without reading the files again.
struct Copied {
    /// Files that arrived whole.
    arrived: Vec<Job>,
    /// Every file that needed a copy, arrived or not.
    tried: Vec<PathBuf>,
    /// Files whose sums left the checksum file before the copy and were not replaced, so get
    /// them back (see `checksums::give_back_sums`).
    given_back: Vec<PathBuf>,
    errors: Vec<String>,
    /// Sums of arrived files, hashed while copying, and the sums from before the run of files
    /// that needed a copy but did not get one, so were not changed.
    ready: HashMap<PathBuf, String>,
    /// The checksum file as this step left it, and whether it still has damaged lines.
    sums: (BTreeMap<BackupRel, String>, bool),
    /// The sums hold changes not yet written to disk, such as normalized key spellings.
    dirty: bool,
}

impl Copied {
    /// Takes the sums of the `changing` files out of the checksum file before they change, into
    /// `held` (see `checksums::drop_sums`).
    fn drop_sums(
        &mut self,
        root: &Path,
        changing: &[PathBuf],
        held: &mut Held,
    ) -> std::io::Result<()> {
        let refs: Vec<&Path> = changing.iter().map(PathBuf::as_path).collect();
        if drop_sums(root, &mut self.sums.0, &refs, held)? {
            // Written again, the file has no damaged lines left and holds the latest changes.
            self.sums.1 = false;
            self.dirty = false;
        }
        Ok(())
    }

    /// Gives back the sums `held` for every file but those `written` (see
    /// `checksums::give_back_sums`).
    fn give_back_sums(&mut self, held: Held, written: &[PathBuf]) {
        let written: HashSet<&Path> = written.iter().map(PathBuf::as_path).collect();
        give_back_sums(
            held,
            |p| written.contains(p),
            &mut self.ready,
            &mut self.given_back,
        );
    }

    /// Saves the sums after a stop: the arrived files and the untouched ones, plus `written`,
    /// and adds `unread` files left without checksums before. Returns a note for any checksum
    /// save failure or files left unread, else empty.
    fn save_sums(
        &self,
        root: &Path,
        written: &[PathBuf],
        unread: usize,
        report: &dyn Fn(Msg),
    ) -> String {
        match self.save_sums_known(root, written, &self.tried, report) {
            Ok(n) => sums_save_note(Ok(n.saturating_add(unread))),
            Err(e) => format!("{}{}", sums_save_note(Err(e)), unread_note(unread)),
        }
    }

    /// Updates the sums for `known` files and those this step touched: new copies and `written`
    /// lose their old sum and get their new one; files left as they were get their old one back.
    fn save_sums_known(
        &self,
        root: &Path,
        written: &[PathBuf],
        known: &[PathBuf],
        report: &dyn Fn(Msg),
    ) -> std::io::Result<usize> {
        let (fresh, known) = self.touched(written, known);
        update_sums_with(root, &fresh, &known, self.ready.clone(), report)
    }

    /// `save_sums_known` at the end of a run, from the folder as it was at the start (`start`)
    /// and the files `rec` moved away since, so neither the folder nor the checksum file is
    /// read again. Returns the sums as saved too. The step's tables of sums are taken, not
    /// copied: nothing saves them again after this.
    fn save_sums_after(
        &mut self,
        root: &Path,
        written: &[PathBuf],
        known: &[PathBuf],
        start: &Disk,
        rec: &Recorder,
        report: &dyn Fn(Msg),
    ) -> std::io::Result<(usize, BTreeMap<BackupRel, String>)> {
        let (fresh, known) = self.touched(written, known);
        let before = Before {
            sums: std::mem::take(&mut self.sums.0),
            damaged: self.sums.1,
            dirty: self.dirty,
            disk: start,
            removed: rec.removed(),
        };
        let saved = update_sums_before(
            root,
            &fresh,
            &known,
            std::mem::take(&mut self.ready),
            before,
            report,
        );
        if saved.is_ok() {
            self.dirty = false;
        }
        saved
    }

    /// The files that are new this run (copies and `written`), and every file to give a sum.
    fn touched(&self, written: &[PathBuf], known: &[PathBuf]) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut fresh: Vec<PathBuf> = self.arrived.iter().map(|j| j.local.clone()).collect();
        fresh.extend(written.iter().cloned());
        let mut known = known.to_vec();
        known.extend(self.tried.iter().cloned());
        known.extend(self.given_back.iter().cloned());
        known.extend(written.iter().cloned());
        (fresh, known)
    }
}

/// Saves the checksums after the copies. `unread` is how many files the personal-data step could
/// not read. Err when Stop was pressed, with a note when saving the checksums failed or left
/// files unread; a problem note is added for either.
fn save_end_sums(
    copy: &mut Copied,
    root: &Path,
    (written, known): (&[PathBuf], &[PathBuf]),
    (disk, rec): (&Disk, &Recorder),
    unread: usize,
    problems: &mut Vec<String>,
    report: &dyn Fn(Msg),
) -> Result<Option<BTreeMap<BackupRel, String>>, String> {
    let mut note = String::new();
    let saved = match copy.save_sums_after(root, written, known, disk, rec, report) {
        Ok((n, sums)) => {
            let n = n.saturating_add(unread);
            if n > 0 {
                let line = unhashed(n);
                note = format!(" {line}");
                problems.push(line);
            }
            Some(sums)
        }
        Err(e) => {
            let line = sums_lost(&e);
            note = format!(" {line}{}", unread_note(unread));
            problems.push(line);
            if unread > 0 {
                problems.push(unhashed(unread));
            }
            None
        }
    };
    if stopped() {
        return Err(format!("{}{note}", JobError::Stopped));
    }
    Ok(saved)
}

/// Copies `jobs` from the phone, with the progress tiles. Before anything is replaced, the
/// sums of the files to replace leave the checksum file, so a crash never leaves an old sum
/// beside a new copy; after the copy, those not replaced get theirs back. `before` is the
/// checksum file from before the run, with whether it has damaged lines, and `existed` says
/// which files the backup had.
#[allow(clippy::too_many_arguments)]
fn copy_files(
    phone: &dyn Device,
    (root, unread): (&Path, usize),
    jobs: Vec<Job>,
    (mut sums, damaged): (BTreeMap<BackupRel, String>, bool),
    dirty: bool,
    existed: &dyn Fn(&Path) -> bool,
    rec: &Recorder,
    seal: Option<&crypt::Key>,
    report: &dyn Fn(Msg),
) -> Result<Copied, String> {
    let tried: Vec<PathBuf> = jobs.iter().map(|j| j.local.clone()).collect();
    let mut held = Held::default();
    let refs: Vec<&Path> = tried.iter().map(PathBuf::as_path).collect();
    let written = drop_sums(root, &mut sums, &refs, &mut held).map_err(|e| {
        format!(
            "Cannot write in {}: {e}{}",
            root.display(),
            unread_note(unread)
        )
    })?;
    // Written again, the file has no damaged lines left and holds the latest changes.
    let damaged = damaged && !written;
    let dirty = dirty && !written;
    // Bytes to copy for each tile (KINDS, then apps), so each tile shows its own progress.
    let apps_dir = root.at(&BackupRel::fixed("apps"));
    let tile = |j: &Job| {
        if j.local.starts_with(&apps_dir) {
            5
        } else {
            kind(&j.remote)
        }
    };
    let mut total = [0; 6];
    for j in &jobs {
        add_to_tile(&mut total, tile(j), j.size);
    }
    report(Msg::Tiles([0; 6], total));
    let copied = std::cell::Cell::new([0; 6]);
    let hasher = Hasher::new();
    // Sums made as the copies were written: sealed ones, hashed as they were sealed.
    let made = std::cell::RefCell::new(HashMap::new());
    let each = |arrived: &[Arrived]| {
        let mut done = copied.get();
        for (j, sum) in arrived {
            add_to_tile(&mut done, tile(j), j.size);
            match sum {
                Some(sum) => {
                    made.borrow_mut().insert(j.local.clone(), sum.clone());
                }
                // Hashed now, while the file is fresh in memory.
                None => hasher.add(j.local.clone()),
            }
        }
        copied.set(done);
        report(Msg::Tiles(done, total));
    };
    let new: HashSet<PathBuf> = tried.iter().filter(|p| !existed(p)).cloned().collect();
    let keep = |old: &Path, how: Keep| {
        match how {
            Keep::Replaced => rec.keep_old(old),
            Keep::Removed => rec.move_old(old),
            Keep::PutBack => rec.put_back(old),
        }
        .is_ok()
    };
    // Each batch's record goes to the drive in one sync before any of its files takes its place.
    let ahead = |batch: &[&Job]| {
        let files: Vec<(&Path, u64, bool)> = batch
            .iter()
            .map(|j| (j.local.as_path(), j.size, new.contains(&j.local)))
            .collect();
        rec.expect(&files);
    };
    let pulled = pull(phone, jobs, root, seal, &ahead, &keep, report, &each);
    for j in &pulled.arrived {
        if new.contains(&j.local) {
            rec.added(&j.local, j.size);
        }
    }
    let arrived: HashSet<&Path> = pulled.arrived.iter().map(|j| j.local.as_path()).collect();
    let mut ready = hasher.finish();
    ready.extend(made.into_inner());
    let mut given_back = Vec::new();
    // A piece of an app that could not be taken back may hold its new copy: it gets no old sum.
    let not_put_back: HashSet<&Path> = pulled.not_put_back.iter().map(PathBuf::as_path).collect();
    give_back_sums(
        held,
        |p| arrived.contains(p) || not_put_back.contains(p),
        &mut ready,
        &mut given_back,
    );
    let copied = Copied {
        tried,
        given_back,
        errors: pulled.errors,
        ready,
        arrived: pulled.arrived,
        sums: (sums, damaged),
        dirty,
    };
    if let Some(why) = pulled.stop {
        let saved = copied.save_sums(root, &[], unread, report);
        return Err(format!("{why}{saved}"));
    }
    Ok(copied)
}

/// What the personal data step did.
#[derive(Default)]
struct Personal {
    /// What became of each kind of data.
    saved: Vec<(&'static str, Kept)>,
    gaps: Vec<String>,
    /// Files written this time.
    written: Vec<PathBuf>,
    /// Picture message attachments the backup holds, new or old.
    held: Vec<PathBuf>,
    /// Set when Stop or an unplug ended the step.
    stop: Option<JobError>,
    /// The helper, kept on the phone with its backup notice open until the whole backup ends:
    /// dropping it closes the notice and removes the helper on every way out.
    helper: Option<Helper>,
}

/// Each kind of personal data: its name, its file in `data`, and how `content query` lists it.
const QUERIES: [(&str, &str, &str); 5] = [
    (
        "Contacts",
        "contacts.txt",
        "content query --uri content://com.android.contacts/data --projection contact_id:mimetype:display_name:data1",
    ),
    (
        "Call history",
        "call_log.txt",
        "content query --uri content://call_log/calls --projection number:name:date:duration:type",
    ),
    (
        "Calendar",
        "calendar.txt",
        "content query --uri content://com.android.calendar/events --projection title:dtstart:dtend:allDay:eventLocation:description:rrule",
    ),
    (
        "Messages",
        "sms.txt",
        "content query --uri content://sms --projection address:date:type:body",
    ),
    // Senders live under each message (mms/<id>/addr), so they follow this line: see
    // `with_senders`.
    (
        "Picture messages",
        "mms.txt",
        // Several reads in one line: each failure is kept in `f`, so the line ends badly when
        // any read did, not only the last.
        "f=0; content query --uri content://mms --projection _id:date:msg_box:sub || f=1; echo; echo Parts:; content query --uri content://mms/part --projection _id:mid:ct:cl:text || f=1; echo; echo Addresses:; [ $f = 0 ]",
    ),
];

/// Picture messages whose senders one line reads: each takes a program of its own, up to a second
/// on a slow phone, and only a whole line shows progress or sees Pause and Stop.
const SENDERS_AT_ONCE: usize = 25;

/// The line that reads the senders of the picture messages `ids`, one `content query` for each
/// message: `content` is a program of its own, started again each time, so this runs only for
/// the messages the helper does not give. Any query that fails ends the line badly.
fn senders_line(ids: &[&str]) -> String {
    let ids: Vec<String> = ids.iter().map(|id| sh_quote(id)).collect();
    format!(
        "f=0; for id in {}; do content query --uri content://mms/$id/addr --projection msg_id:address:type || f=1; done; [ $f = 0 ]",
        ids.join(" ")
    )
}

/// `listed`, the picture messages and their parts as [`QUERIES`] reads them, ending with
/// `Addresses:`, followed by each message's senders as one `content query` of
/// `content://mms/<id>/addr` for each message prints them. The helper reads those in its own
/// process, not one phone program a message; the messages it did not give, all of them when it
/// did not start, are read on the phone, in batches, by the ids `listed` holds. That can take
/// many minutes, so `report` hears how far it is after each batch. None when that read failed,
/// was cut short or was stopped.
fn with_senders(
    phone: &dyn Device,
    helper: Option<&Helper>,
    listed: String,
    report: &dyn Fn(Msg),
) -> Result<Option<String>, JobError> {
    let ids: Vec<String> = mms_tables(&listed)
        .map(|(list, ..)| list.into_iter().map(|[id, ..]| id).collect())
        .unwrap_or_default();
    let given: HashMap<String, Vec<Value>> = helper
        .and_then(|h| h.items("mms").ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|mut item| {
            let id = item.get("_id")?.as_str()?.to_string();
            let people = item
                .get_mut("addresses")?
                .as_array_mut()
                .map(std::mem::take)?;
            Some((id, people))
        })
        .collect();
    let mut text = listed;
    let mut left: Vec<&str> = Vec::new();
    for id in &ids {
        match given.get(id) {
            Some(people) => text += &sender_rows(id, people),
            None => left.push(id),
        }
    }
    if left.is_empty() {
        return Ok(Some(text));
    }
    let total = ids.len();
    let mut done = total.saturating_sub(left.len());
    let say = |done: usize| {
        report(Msg::Step {
            done,
            total,
            line: format!(
                "Reading who sent picture messages: {} of {}",
                words::count(done),
                words::count(total)
            ),
        })
    };
    say(done);
    let cmd = ended(&senders_line(&[]));
    for batch in left
        .chunks(SENDERS_AT_ONCE)
        .flat_map(|c| batches(&cmd, c, LINE))
    {
        if let Some(why) = hold_phone(phone) {
            return Err(why);
        }
        if let Some(why) = phone.interrupted() {
            return Err(why);
        }
        let said = phone
            .shell(&ended(&senders_line(batch)))
            .unwrap_or_default();
        let Some(body) = complete(&said) else {
            return Ok(None);
        };
        text += body;
        done = done.saturating_add(batch.len());
        say(done);
    }
    Ok(Some(text))
}

/// The senders `people` of picture message `id`, as `content query` prints them: a row each,
/// numbered from 0, or "No result found." for none. An empty value prints as NULL: the helper
/// gives both as empty, and a backup reads both as empty.
fn sender_rows(id: &str, people: &[Value]) -> String {
    if people.is_empty() {
        return "No result found.\n".into();
    }
    let shown = |p: &Value, key: &str| match p.get(key).and_then(Value::as_str).unwrap_or("") {
        "" => "NULL".to_string(),
        value => value.to_string(),
    };
    people
        .iter()
        .enumerate()
        .map(|(n, p)| {
            format!(
                "Row: {n} msg_id={id}, address={}, type={}\n",
                shown(p, "address"),
                shown(p, "type")
            )
        })
        .collect()
}

/// The start of the last line [`ended`] prints: `0` follows when the phone printed no error
/// and the query ended well.
const DATA_END: &str = "__pb_end=";

/// `query`, ending with a line that says whether the phone printed an error or the query
/// failed. `content` ends well even when its provider fails partway, and its error text never
/// reaches this computer, so the phone looks at that text, and at the query's exit code (not
/// 0 when it was killed), itself.
pub(crate) fn ended(query: &str) -> String {
    format!(
        "{{ e=$( {{ {query}; }} 2>&1 >&3 ); s=$?; }} 3>&1; echo; case \"$e\" in *Exception*|*Error*) echo {DATA_END}1;; *) echo {DATA_END}$s;; esac"
    )
}

/// What a line made by [`ended`] printed before its end line, exactly as the query alone would
/// have; None when that line is missing (the answer was cut short) or says the phone printed an
/// error.
pub(crate) fn complete(said: &str) -> Option<&str> {
    let (body, last) = said.trim_end_matches(['\r', '\n']).rsplit_once('\n')?;
    (last.trim_end() == format!("{DATA_END}0")).then(|| body.strip_suffix('\r').unwrap_or(body))
}

/// True for a whole answer of `content query`: rows, or none.
pub(crate) fn listed(text: &str) -> bool {
    text.starts_with("Row:") || text.starts_with("No result")
}

/// Saves the personal data before anything else of the backup, with its checksums: the sums of
/// the picked kinds leave the checksum file (`sums`, with whether it has damaged lines) before
/// anything of them changes; then each file written gets its new sum and each one left as it was
/// its old one back, all saved before the file part starts. Returns what the step did, the sums as
/// saved and how many files could not be read for theirs. Err when Stop or an unplug ended the
/// step, or the checksum file could not be written.
fn personal_first(
    phone: &dyn Device,
    root: &Path,
    (mut sums, damaged, dirty): (BTreeMap<BackupRel, String>, bool, bool),
    disk: &Disk,
    rec: &Recorder,
    picked: ([bool; 4], bool),
    report: &dyn Fn(Msg),
) -> Result<(Personal, BTreeMap<BackupRel, String>, usize, bool), String> {
    let cannot = |e: std::io::Error| format!("Cannot write in {}: {e}", root.display());
    let changing: Vec<PathBuf> = sums
        .keys()
        .filter(|k| of_kinds(k, picked.0))
        .map(|k| root.at(k))
        .collect();
    let refs: Vec<&Path> = changing.iter().map(PathBuf::as_path).collect();
    let mut held = Held::default();
    let wrote = drop_sums(root, &mut sums, &refs, &mut held).map_err(cannot)?;
    // Lines that could not be used are in no sum taken out, yet may name a file about to change.
    if damaged && !wrote {
        write_sums(root, &sums).map_err(cannot)?;
    }
    let dirty = dirty && !wrote && !damaged;
    let data = save_personal(phone, root, rec, picked, report);
    // Drops before `data`, so a helper in `data` sees a swap before it is dropped.
    let _refresh = crate::job::RefreshPhone(phone);
    // Nothing was copied: only the personal data's sums change.
    let mut step = Copied {
        arrived: Vec::new(),
        tried: Vec::new(),
        given_back: Vec::new(),
        errors: Vec::new(),
        ready: HashMap::new(),
        // Written again, the file has no damaged lines left.
        sums: (sums, false),
        dirty,
    };
    step.give_back_sums(held, &data.written);
    if let Some(why) = data.stop {
        let saved = step.save_sums(root, &data.written, 0, report);
        return Err(format!("{why}{saved}"));
    }
    let (unread, sums) = step
        .save_sums_after(root, &data.written, &data.held, disk, rec, report)
        .map_err(cannot)?;
    Ok((data, sums, unread, step.dirty))
}

/// True for a file of `data/`, plain or sealed, that saving the picked `kinds` can write: the
/// lists of [`QUERIES`], what [`write_kind`] makes from them, and the pictures of messages. In any
/// letter case: Windows takes `Contacts.txt` for the same file.
fn of_kinds(file: &BackupRel, kinds: [bool; 4]) -> bool {
    let file = fold_case(file.as_str());
    let plain = plain_rel(&file);
    let Some(name) = plain.strip_prefix("data/") else {
        return false;
    };
    QUERIES.iter().any(|(label, list, _)| {
        let rest = name.strip_prefix(list.trim_end_matches(".txt"));
        kinds.get(kind_of(label)).copied().unwrap_or(false)
            && rest.is_some_and(|r| [".txt", ".json", ".vcf"].contains(&r) || r.starts_with('/'))
    })
}

/// Saves contacts, call log, messages, calendar and picture messages as text, read through the
/// helper app where it starts. Many phones refuse these to ADB; the summary says so.
fn save_personal(
    phone: &dyn Device,
    root: &Path,
    rec: &Recorder,
    (kinds, keep_helper): ([bool; 4], bool),
    report: &dyn Fn(Msg),
) -> Personal {
    let status = |s: &str| report(Msg::Status(s.into()));
    // Installing the helper and asking for each list take a while: Stop is seen first.
    if let Some(e) = phone.interrupted() {
        return Personal {
            stop: Some(e),
            ..Personal::default()
        };
    }
    // shortcut: a helper that starts and then fails a list gives no reason; show one when a test phone does this.
    let put = phone.helper_put(keep_helper);
    if let Some(why) = hold_phone(phone) {
        return Personal {
            stop: Some(why),
            ..Personal::default()
        };
    }
    let (helper, why) = match phone.helper(put, &status) {
        Ok(mut helper) => {
            if keep_helper {
                helper.keep();
            }
            // Open until the end of the whole backup, so the phone stays awake through the file
            // part too.
            helper.show_backup_notice();
            (Some(helper), None)
        }
        Err(why) => (None, Some(why)),
    };
    // After the helper, so this drops first and refreshes the cached answer the helper reads.
    let _refresh = crate::job::RefreshPhone(phone);
    let dir = root.at(&BackupRel::fixed(DATA));
    let mut out = Personal::default();
    // A kind left out is not read, and keeps its last copy in the backup.
    let picked = QUERIES
        .iter()
        .filter(|(label, ..)| kinds.get(kind_of(label)).copied().unwrap_or(false));
    let total = kinds.iter().filter(|on| **on).count();
    let mut picked = picked.peekable();
    let mut gaps_before = 0;
    while let Some(&(label, file, query)) = picked.next() {
        if let Some(e) = phone.interrupted() {
            out.stop = Some(e);
            break;
        }
        let done = kinds.iter().take(kind_of(label)).filter(|on| **on).count();
        report(Msg::Step {
            done,
            total,
            line: format!(
                "Saving {} ({} of {total})…",
                label.to_lowercase(),
                done.saturating_add(1)
            ),
        });
        let said = phone.shell(&ended(query)).unwrap_or_default();
        // A list the phone broke off partway, or one cut short, must not replace the last full
        // copy: it is read as no answer.
        let mut old = complete(&said).unwrap_or_default().to_string();
        if file == "mms.txt" && !old.is_empty() {
            match with_senders(phone, helper.as_ref(), old, report) {
                Ok(Some(said)) => old = said,
                Ok(None) => old = String::new(),
                Err(why) => {
                    out.stop = Some(why);
                    break;
                }
            }
        }
        let keys = helper::kind_of(file).map_or(&[][..], |(_, keys)| keys);
        let fuller = helper::fuller(&old, keys, helper.as_ref().and_then(|h| h.read(file)));
        let (text, json) = (fuller.text, fuller.json);
        // A cut-off answer still starts with "Row:" and would replace the last full copy.
        if let Some(e) = phone.interrupted() {
            out.stop = Some(e);
            break;
        }
        let ok = listed(&text);
        if let Some(note) = helper::note(file, &old, &text, ok, why.as_deref())
            && !out.gaps.contains(&note)
        {
            out.gaps.push(note);
        }
        if ok && let Some(note) = helper::plain_note(label, fuller.plain) {
            out.gaps.push(note);
        }
        let mut kept = if ok { Kept::Saved } else { Kept::Refused };
        if ok {
            if file == "mms.txt" {
                let saving = |done: usize, total: usize| {
                    report(Msg::Step {
                        done,
                        total,
                        line: format!(
                            "Saving picture messages: {} of {}",
                            words::count(done),
                            words::count(total)
                        ),
                    })
                };
                let mms = dir.at(&BackupRel::fixed("mms"));
                let att = mms_attachments(phone, helper.as_ref(), &mms, rec, &text, &saving);
                if !att.all_saved {
                    kept = Kept::Partly;
                }
                out.written.extend(att.written);
                out.held.extend(att.held);
                if att.stop.is_some() {
                    out.stop = att.stop;
                    break;
                }
            }
            if let Err(e) = write_kind(rec, &dir, file, &text, json.as_deref(), &mut out.written) {
                kept = Kept::NotSaved;
                out.gaps.push(format!(
                    "{label} could not be saved on this computer ({e}). Free up space or check the drive, then back up again."
                ));
            }
        }
        out.saved.push((label, kept));
        // Messages are settled with their picture messages, the next list.
        let kind = kind_of(label);
        if picked.peek().is_none_or(|(next, ..)| kind_of(next) != kind) {
            let gap = out.gaps.len() > gaps_before;
            gaps_before = out.gaps.len();
            let lists = out.saved.iter().filter(|(list, _)| kind_of(list) == kind);
            let kept = lists
                .map(|(_, kept)| *kept)
                .reduce(|texts, pictures| match (texts, pictures) {
                    (Kept::Saved, Kept::Saved) => Kept::Saved,
                    (Kept::Saved, _) => Kept::Partly,
                    _ => texts,
                })
                .unwrap_or(kept);
            report(Msg::Settled(Settled { kind, kept, gap }));
        }
    }
    out.helper = helper;
    out
}

/// Which of the kinds of personal data (`restore::PERSONAL`) the list `label` of [`QUERIES`]
/// belongs to. Picture messages are part of Messages.
fn kind_of(label: &str) -> usize {
    let kind = if label == "Picture messages" {
        "Messages"
    } else {
        label
    };
    PERSONAL.iter().position(|k| *k == kind).unwrap_or(0)
}

/// Saves one kind of personal data in `dir`: the helper's JSON, then the text a restore reads,
/// then for contacts the vCard people open or import. Stops at the first file that fails, so the
/// vCard is never from a later backup than the text (a JSON that is, restore sees and leaves).
/// Each file saved goes into `written`.
fn write_kind(
    rec: &Recorder,
    dir: &Path,
    file: &str,
    text: &str,
    json: Option<&str>,
    written: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    let path = dir.at(&BackupRel::new(file).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{file} is not a name a backup can hold"),
        )
    })?);
    if let Some(json) = json {
        written.push(keep_data(rec, &path.with_extension("json"), json)?);
    }
    written.push(keep_data(rec, &path, text)?);
    if file == "contacts.txt" {
        written.push(keep_data(
            rec,
            &dir.at(&BackupRel::fixed("contacts.vcf")),
            &vcard(json, text),
        )?);
    }
    Ok(())
}

/// Paths near Windows' 260-character limit, which adb.exe cannot write to. Windows counts
/// UTF-16 units, so a character outside Latin counts once, not as its UTF-8 bytes. adb on Linux
/// has no such limit: there no path is too long.
pub fn too_long(path: &Path) -> bool {
    !cfg!(target_os = "linux") && path.to_string_lossy().encode_utf16().count() > 240
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::listing::printed;

    /// `path` (with `/`) inside `root`.
    fn at(root: &Path, path: &str) -> PathBuf {
        root.at(&BackupRel::new(path).unwrap())
    }
    use crate::backup::checksums::{read_sums, sha256};
    use crate::backup::pull::tests::{FakePhone, job};

    /// The four `Device` methods the test phones here stub the same way.
    macro_rules! stub_device {
        () => {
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
        };
    }

    /// A [`FakePhone`] that holds no ID file and keeps the one it is given.
    struct Tagged(FakePhone);

    impl Device for Tagged {
        fn serial(&self) -> &str {
            self.0.serial()
        }
        fn id(&self) -> String {
            self.0.id()
        }
        fn tag(&self) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn put_tag(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            self.0.shell(line)
        }
        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            self.0.shell_to_end(line)
        }
        fn pull(&self, remotes: &[&str], to: &Path) {
            self.0.pull(remotes, to)
        }
        fn push(&self, locals: &[PathBuf], to: &str) -> Result<(), String> {
            self.0.push(locals, to)
        }
        fn install(&self, apks: &[PathBuf]) -> Result<(), String> {
            self.0.install(apks)
        }
        fn connected(&self) -> bool {
            self.0.connected()
        }
        fn helper(&self, _: helper::Put, _: &dyn Fn(&str)) -> Result<Helper, String> {
            Err("no helper in a unit test".into())
        }
    }

    /// A phone whose own serial number changes from one answer to the next.
    struct ChangingId {
        serial: String,
        ids: std::sync::Mutex<std::collections::VecDeque<String>>,
        put: std::sync::Mutex<Vec<String>>,
    }

    impl ChangingId {
        fn new(serial: &str, ids: &[&str]) -> Self {
            ChangingId {
                serial: serial.into(),
                ids: std::sync::Mutex::new(ids.iter().map(|s| s.to_string()).collect()),
                put: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl Device for ChangingId {
        fn serial(&self) -> &str {
            &self.serial
        }
        fn id(&self) -> String {
            self.ids.lock().unwrap().pop_front().unwrap_or_default()
        }
        fn android_id(&self) -> Option<String> {
            None
        }
        fn tag(&self) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn put_tag(&self, tag: &str) -> Result<(), String> {
            self.put.lock().unwrap().push(tag.into());
            Ok(())
        }
        fn shell(&self, _: &str) -> Result<String, String> {
            Ok(String::new())
        }
        fn shell_to_end(&self, _: &str) -> Result<String, String> {
            Ok(String::new())
        }
        stub_device!();
    }

    #[test]
    fn next_folder_uses_one_answer_for_the_name_and_the_shared_serial_check() {
        let dest = tempfile::tempdir().unwrap();
        fs::create_dir_all(dest.path().join("Pixel_0123456789ABCDEF")).unwrap();
        let phone = ChangingId::new("adb-a", &["0123456789ABCDEF", "R58M123"]);

        let found = next_folder_state(&phone, "Pixel", dest.path()).unwrap();

        assert!(matches!(found, NextFolder::Unsure(_)));
    }

    #[test]
    fn give_back_uses_one_answer_for_the_name_and_the_shared_serial_check() {
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path().join("Pixel_R58M123");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join(crate::backup::tag::PHONE_TAG),
            format!("{}\nPixel\n", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        )
        .unwrap();
        let phone = ChangingId::new("adb-a", &["R58M123", "0123456789ABCDEF"]);

        let said = crate::backup::tag::give_back(&phone, "Pixel", &root);

        assert_eq!(said, Some(crate::backup::tag::ID_PUT_BACK));
        assert_eq!(
            phone.put.lock().unwrap().as_slice(),
            ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]
        );
    }

    /// A phone whose identity a test can swap, and which records every ID file write.
    struct SwapPhone {
        serial: String,
        id: std::sync::Mutex<String>,
        android_id: std::sync::Mutex<Option<String>>,
        tag: std::sync::Mutex<Option<String>>,
        put: std::sync::Mutex<Vec<String>>,
        helper_calls: std::sync::atomic::AtomicUsize,
        /// Pause, swap and Resume when the helper is about to go on.
        swap_on_helper_put: std::sync::Mutex<Option<crate::job::Cancel>>,
        /// Pause, swap and Stop on the first personal-data query.
        stop_on_query: std::sync::Mutex<Option<crate::job::Cancel>>,
    }

    impl SwapPhone {
        fn new(android_id: Option<&str>, tag: Option<&str>) -> Self {
            Self {
                serial: "adb-a".into(),
                id: std::sync::Mutex::new("PHONEA".into()),
                android_id: std::sync::Mutex::new(android_id.map(str::to_string)),
                tag: std::sync::Mutex::new(tag.map(str::to_string)),
                put: std::sync::Mutex::new(Vec::new()),
                helper_calls: std::sync::atomic::AtomicUsize::new(0),
                swap_on_helper_put: std::sync::Mutex::new(None),
                stop_on_query: std::sync::Mutex::new(None),
            }
        }

        fn swap(&self) {
            *self.id.lock().unwrap() = "PHONEB".into();
            *self.android_id.lock().unwrap() = Some("bbb222".into());
            *self.tag.lock().unwrap() = Some("tag-b".into());
        }
    }

    impl Device for SwapPhone {
        fn serial(&self) -> &str {
            &self.serial
        }
        fn id(&self) -> String {
            self.id.lock().unwrap().clone()
        }
        fn android_id(&self) -> Option<String> {
            self.android_id.lock().unwrap().clone()
        }
        fn tag(&self) -> Result<Option<String>, String> {
            Ok(self.tag.lock().unwrap().clone())
        }
        fn put_tag(&self, tag: &str) -> Result<(), String> {
            self.put.lock().unwrap().push(tag.into());
            *self.tag.lock().unwrap() = Some(tag.into());
            Ok(())
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            if line.contains("content query")
                && let Some(cancel) = self.stop_on_query.lock().unwrap().take()
            {
                cancel.pause(true);
                self.swap();
                cancel.stop();
            }
            Ok(String::new())
        }
        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            self.shell(line)
        }
        stub_device!();
        fn helper_put(&self, _: bool) -> helper::Put {
            if let Some(cancel) = self.swap_on_helper_put.lock().unwrap().take() {
                cancel.pause(true);
                self.swap();
                cancel.pause(false);
            }
            helper::Put::Fresh
        }
        fn helper(&self, _: helper::Put, _: &dyn Fn(&str)) -> Result<Helper, String> {
            self.helper_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err("no helper in this test".into())
        }
    }

    fn empty_pick() -> Pick {
        Pick {
            files: false,
            apps: false,
            data: false,
            ..Pick::default()
        }
    }

    /// Prepares a backup of `phone`, then pauses, swaps the phone for another, presses Stop and
    /// runs the backup: returns its error after checking no ID was written to the other phone.
    fn backup_stopped_after_swap(
        dest: &Path,
        phone: &SwapPhone,
        answers: &[tag::FolderAnswer],
    ) -> String {
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        let prepared = prepare_backup(phone, "Pixel", dest, answers, &|_| {}).unwrap();
        cancel.pause(true);
        phone.swap();
        cancel.stop();
        let err = match adb_backup_prepared(phone, "Pixel", dest, empty_pick(), prepared, &|_| {}) {
            Err(e) => e,
            Ok(_) => panic!("the backup wrote to the other phone"),
        };
        assert!(phone.put.lock().unwrap().is_empty(), "{err}");
        err
    }

    /// A tagged Pixel folder, its phone and a job watching it, ready for the identity checks.
    fn watched_pixel() -> (
        tempfile::TempDir,
        PathBuf,
        SwapPhone,
        crate::job::Cancel,
        crate::job::Entered,
    ) {
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path().join("Pixel_PHONEA");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join(crate::backup::tag::PHONE_TAG),
            format!("{}\nPixel\n", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        )
        .unwrap();
        let phone = SwapPhone::new(Some("aaa111"), None);
        let cancel = crate::job::Cancel::new();
        let entered = cancel.enter();
        crate::job::watch_phone(&phone);
        (dest, root, phone, cancel, entered)
    }

    #[test]
    fn pause_then_swap_does_not_write_the_id_file_on_the_other_phone() {
        let dest = tempfile::tempdir().unwrap();
        let phone = SwapPhone::new(Some("aaa111"), None);

        let err = backup_stopped_after_swap(dest.path(), &phone, &[]);

        assert_eq!(err, JobError::AnotherPhone.to_string());
    }

    #[test]
    fn pause_then_swap_does_not_write_the_id_file_early_on_the_other_phone() {
        let dest = tempfile::tempdir().unwrap();
        let phone = SwapPhone::new(None, None);
        let answers = [tag::FolderAnswer {
            phone: "adb-a".into(),
            model: "Pixel".into(),
            android_id: None,
            phone_id: None,
            folder: dest.path().join("Pixel_PHONEA"),
            yes: false,
        }];

        let err = backup_stopped_after_swap(dest.path(), &phone, &answers);

        assert_eq!(err, JobError::AnotherPhone.to_string());
    }

    #[test]
    fn pause_then_swap_does_not_put_the_id_file_back_on_the_other_phone() {
        let (_dest, root, phone, cancel, _job) = watched_pixel();
        cancel.pause(true);
        *phone.android_id.lock().unwrap() = Some("bbb222".into());
        cancel.stop();
        let said = crate::backup::tag::give_back(&phone, "Pixel", &root);
        assert!(phone.put.lock().unwrap().is_empty(), "{said:?}");
        assert_eq!(said, None);
    }

    #[test]
    fn pause_then_stop_on_the_same_phone_still_puts_the_id_file_back() {
        let (_dest, root, phone, cancel, _job) = watched_pixel();
        cancel.pause(true);
        cancel.stop();
        let said = crate::backup::tag::give_back(&phone, "Pixel", &root);
        assert_eq!(said, Some(crate::backup::tag::ID_PUT_BACK));
        assert_eq!(
            phone.put.lock().unwrap().as_slice(),
            ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]
        );
    }

    #[test]
    fn give_back_then_a_pause_still_sees_the_same_phone() {
        let (_dest, root, phone, cancel, _job) = watched_pixel();
        let said = crate::backup::tag::give_back(&phone, "Pixel", &root);
        assert_eq!(said, Some(crate::backup::tag::ID_PUT_BACK));
        cancel.pause(true);
        cancel.pause(false);
        assert!(crate::job::same_phone_now(&phone));
        assert!(!crate::job::other_phone("adb-a"));
    }

    fn personal_pick() -> Pick {
        Pick {
            files: false,
            apps: false,
            data: true,
            personal: [true, false, false, false],
            ..Pick::default()
        }
    }

    #[test]
    fn pause_then_swap_does_not_install_the_helper_on_the_other_phone() {
        let dest = tempfile::tempdir().unwrap();
        let phone = SwapPhone::new(Some("aaa111"), Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        let prepared = prepare_backup(&phone, "Pixel", dest.path(), &[], &|_| {}).unwrap();
        *phone.swap_on_helper_put.lock().unwrap() = Some(cancel.clone());
        let _ = adb_backup_prepared(
            &phone,
            "Pixel",
            dest.path(),
            personal_pick(),
            prepared,
            &|_| {},
        );
        assert_eq!(
            phone
                .helper_calls
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
    }

    #[test]
    fn pause_swap_and_stop_during_personal_backup_refreshes_before_the_helper_drops() {
        let dest = tempfile::tempdir().unwrap();
        let phone = SwapPhone::new(Some("aaa111"), Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        let prepared = prepare_backup(&phone, "Pixel", dest.path(), &[], &|_| {}).unwrap();
        *phone.stop_on_query.lock().unwrap() = Some(cancel.clone());
        let err = match adb_backup_prepared(
            &phone,
            "Pixel",
            dest.path(),
            personal_pick(),
            prepared,
            &|_| {},
        ) {
            Err(e) => e,
            Ok(_) => panic!("the backup went on after Stop"),
        };
        assert!(
            crate::job::other_phone(phone.serial()),
            "the helper would drop before the swap was cached: {err}"
        );
    }

    #[test]
    fn a_backup_walks_its_folder_once() {
        let dir = tempfile::tempdir().unwrap();
        let phone = Tagged(FakePhone::new(&[]));
        let pick = Pick {
            files: false,
            apps: false,
            data: false,
            ..Pick::default()
        };
        let walks = crate::disk::walks();

        let done = adb_backup(&phone, "Pixel", dir.path(), pick, &|_| {});

        assert!(done.is_ok(), "{:?}", done.err());
        assert_eq!(crate::disk::walks() - walks, 1);
    }

    #[test]
    fn a_picked_kinds_files_are_known_in_any_letter_case_plain_or_sealed() {
        let of = |file: &str, kind: usize| {
            let mut kinds = [false; 4];
            kinds[kind] = true;
            of_kinds(&BackupRel::new(file).unwrap(), kinds)
        };

        // Windows takes both spellings for the same file.
        assert!(of("data/Contacts.txt", 0) && of("data/CONTACTS.VCF.pbenc", 0));
        assert!(of("data/mms/1_a.jpg.pbenc", 3) && of("data/MMS/parts.txt", 3));
        assert!(!of("data/contacts.txt", 3) && !of("data/contacts-merged.vcf", 0));
        assert!(!of("files/data/sms.txt", 3));
    }

    #[test]
    fn tops_command_quotes_a_root_with_a_quote_and_space_and_calls_no_ls() {
        let cmd = tops_command("/sdcard/Jo's phone");

        assert!(cmd.contains("cd '/sdcard/Jo'\\''s phone/' &&"), "{cmd}");
        assert!(!cmd.contains("ls "), "{cmd}");
        assert!(
            cmd.contains("*$'\\n'*|*$'\\r'*) [ -d \"$f\" ] && print -r -- /; continue ;;"),
            "{cmd}"
        );
    }

    /// A sealed copy is hashed as it is sealed: it is not queued to be read again. A plain one
    /// still is.
    #[test]
    fn a_sealed_copy_is_not_read_again_for_its_sum() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let phone = FakePhone::new(&[("/sdcard/a.txt", "secret"), ("/sdcard/b.txt", "plain")]);
        let sealed = job(root, "/sdcard/a.txt", "files/a.txt.pbenc", 6);
        let plain = job(root, "/sdcard/b.txt", "files/b.txt", 5);
        let rec = Recorder::start(root, "test").unwrap();
        // Marked after the history is started, which would read the mark as a real one.
        crate::backup::pull::tests::in_a_backup_with_a_password(root);
        let key = crypt::Key::random();
        let adds = crate::backup::checksums::hasher_adds();

        let copied = copy_files(
            &phone,
            (root, 0),
            vec![sealed.clone(), plain.clone()],
            (BTreeMap::new(), false),
            false,
            &|_| false,
            &rec,
            Some(&key),
            &|_| {},
        )
        .unwrap();

        assert_eq!(copied.arrived.len(), 2, "{:?}", copied.errors);
        assert_eq!(crate::backup::checksums::hasher_adds() - adds, 1);
        for j in [&sealed, &plain] {
            assert_eq!(copied.ready[&j.local], sha256(&j.local).unwrap());
        }
    }

    /// A drive without hard links keeps a full copy of the old copy at each job's path, so
    /// the space check counts it; the plain copy beside a sealed one is only moved, so it is
    /// not counted; a drive with hard links counts only the new copies.
    #[test]
    fn a_fat_drive_counts_the_copies_history_keeps() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let jobs = vec![
            job(root, "/sdcard/a.jpg", "files/a.jpg", 100),
            job(root, "/sdcard/b.jpg", "files/b.jpg", 50),
            job(root, "/sdcard/c.jpg", "files/c.jpg.pbenc", 100),
        ];
        let stamp = |p: &Path| {
            if p.ends_with("a.jpg") {
                Some((30, 0))
            } else if p.ends_with("c.jpg.pbenc") {
                Some((40, 0))
            } else if p.ends_with("c.jpg") {
                Some((25, 0))
            } else {
                None
            }
        };

        assert_eq!(room_needed(&jobs, stamp, false), 250);
        assert_eq!(room_needed(&jobs, stamp, true), 320);
    }

    /// On a FAT32 drive a file of 4 GB or more is left out, named, instead of failing at copy
    /// time; on any other drive nothing is left out.
    #[test]
    fn a_file_of_4_gb_or_more_is_left_out_on_a_fat32_drive() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let most = usize::try_from(FAT32_MOST).unwrap();
        let big = job(root, "/sdcard/movie.mp4", "files/movie.mp4", most + 1);
        let edge = job(root, "/sdcard/just.mp4", "files/just.mp4", most);
        let mut problems = Vec::new();
        let mut apps = HashMap::new();

        let mut jobs = vec![big.clone(), edge.clone()];
        let left = leave_out_too_big(&mut jobs, false, &mut apps, &mut problems);
        assert_eq!(jobs, vec![big.clone(), edge.clone()]);
        assert!(problems.is_empty() && left.paths.is_empty() && left.apps.is_empty());

        let left = leave_out_too_big(&mut jobs, true, &mut apps, &mut problems);
        assert_eq!(jobs, vec![edge]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("/sdcard/movie.mp4"), "{problems:?}");
        assert_eq!(left.paths, [big.local]);
    }

    /// A file already in the backup that grew to 4 GB or more on the phone is left out on
    /// FAT32, but still counts as seen: its smaller copy is not recorded as gone and stays.
    #[test]
    fn a_file_left_out_on_fat32_keeps_its_smaller_copy_and_is_not_gone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rel = "files/DCIM/movie.mp4";
        let copy = at(root, rel);
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::write(&copy, "small").unwrap();
        let sums = BTreeMap::from([(BackupRel::new(rel).unwrap(), sha256(&copy).unwrap())]);
        let most = usize::try_from(FAT32_MOST).unwrap();
        // The old copy is plain, the new one would be sealed: both names are seen.
        let mut jobs = vec![job(
            root,
            "/sdcard/DCIM/movie.mp4",
            &format!("{rel}.pbenc"),
            most + 1,
        )];
        let mut apps = HashMap::new();
        let mut problems = Vec::new();

        let left = leave_out_too_big(&mut jobs, true, &mut apps, &mut problems);

        assert!(jobs.is_empty());
        let everything = seen_paths(Vec::new(), Vec::new(), left.paths);
        let gone = gone_from(root, &sums, &["files".to_string()], &everything);
        assert!(gone.is_empty(), "{gone:?}");
        assert_eq!(fs::read_to_string(&copy).unwrap(), "small");
    }

    /// An app with a piece of 4 GB or more left out is left out whole: its old copies stay, no
    /// list is written for it, and it is named as keeping its last backup.
    #[test]
    fn an_app_with_a_piece_too_big_for_fat32_is_left_out_whole() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let x = root.join("apps").join("com.x");
        let y = root.join("apps").join("com.y");
        let most = usize::try_from(FAT32_MOST).unwrap();
        let base_x = job(root, "/data/app/com.x/base.apk", "apps/com.x/base.apk", 10);
        let split_x = job(
            root,
            "/data/app/com.x/split.apk",
            "apps/com.x/split.apk",
            most + 1,
        );
        let base_y = job(root, "/data/app/com.y/base.apk", "apps/com.y/base.apk", 10);
        let mut jobs = vec![base_x.clone(), split_x.clone(), base_y.clone()];
        let mut apps = HashMap::from([
            (
                x.clone(),
                HashSet::from(["base.apk".to_string(), "split.apk".to_string()]),
            ),
            (y.clone(), HashSet::from(["base.apk".to_string()])),
        ]);
        let mut problems = Vec::new();

        let left = leave_out_too_big(&mut jobs, true, &mut apps, &mut problems);

        assert_eq!(jobs, vec![base_y.clone()]);
        assert_eq!(left.apps, BTreeSet::from([x.clone()]));
        assert_eq!(left.paths.len(), 2, "{:?}", left.paths);
        assert!(left.paths.contains(&base_x.local) && left.paths.contains(&split_x.local));
        assert!(
            problems
                .iter()
                .any(|p| p.contains("/data/app/com.x/split.apk")),
            "{problems:?}"
        );
        assert!(
            problems.contains(&app_too_big_for_fat32("com.x")),
            "{problems:?}"
        );
        assert!(
            !problems
                .iter()
                .any(|p| p.contains("did not list every installer")),
            "{problems:?}"
        );
        let pieces = app_pieces(&jobs, &apps);
        assert_eq!(
            piece_lists(&pieces, &HashSet::new()),
            [(y.join(PIECES), "base.apk\t10\n".to_string())]
        );
        let old = [x.join("base.apk"), x.join("split.apk")];
        assert!(stale_apks(old.iter(), &apps, &HashSet::new()).is_empty());
    }

    #[test]
    fn a_stop_before_personal_data_asks_the_phone_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let rec = Recorder::start(dir.path(), "test").unwrap();
        let mut phone = FakePhone::new(&[]);
        // Stopped already: one pull past the last one allowed.
        phone.pulls_before_stop = 0;
        phone.pulls.store(1, std::sync::atomic::Ordering::Relaxed);

        let out = save_personal(&phone, dir.path(), &rec, ([true; 4], false), &|_| {});

        assert_eq!(out.stop, Some(JobError::Stopped));
        assert_eq!(phone.shells.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert!(out.written.is_empty());
    }

    /// Runs the picture-message read on this computer's shell, with a `content` that is killed
    /// silently on the parts: the read must not count as whole.
    #[cfg(unix)]
    #[test]
    fn a_picture_message_read_killed_partway_is_not_whole() {
        let (_, _, mms) = QUERIES[4];
        let run = |parts_fail: bool| {
            let content = format!(
                "content() {{ case \"$*\" in *mms/part*) {} ;; *) echo 'Row: 0 _id=1' ;; esac; }}; ",
                if parts_fail {
                    "return 137"
                } else {
                    "echo 'Row: 0 _id=7'"
                }
            );
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(content + &ended(mms))
                .output()
                .unwrap();
            complete(&String::from_utf8_lossy(&out.stdout)).map(str::to_string)
        };

        assert!(run(false).is_some_and(|text| text.contains("_id=7")));
        assert_eq!(run(true), None);
    }

    #[test]
    fn a_listed_path_with_a_doubled_slash_is_still_inside_its_storage() {
        assert_eq!(under("/sdcard//DCIM/a.jpg", "/sdcard"), Some("DCIM/a.jpg"));
        assert_eq!(under("/sdcard/DCIM/a.jpg", "/sdcard"), Some("DCIM/a.jpg"));
        assert_eq!(under("/sdcard2/a.jpg", "/sdcard"), None);
    }

    #[test]
    fn sizes_come_only_from_a_listing_the_phone_finished() {
        let whole = "5 1700000000 /sdcard/a.jpg\n7 1700000000 /sdcard/DCIM/b.jpg\n__pb_end=0\n";
        let part =
            "5 1700000000 /sdcard/a.jpg\nfind: '/sdcard/Private': Permission denied\n__pb_end=1\n";

        assert_eq!(
            measured(&printed(whole, ""), "/sdcard"),
            Ok(vec![
                ("a.jpg".to_string(), 5),
                ("DCIM/b.jpg".to_string(), 7)
            ])
        );
        assert_eq!(
            measured(&printed(part, ""), "/sdcard"),
            Err(NOT_MEASURED.into())
        );
        assert_eq!(
            measured("5 1700000000 /sdcard/a.jpg\n", "/sdcard"),
            Err(NOT_MEASURED.into())
        );
    }

    #[test]
    fn a_denied_folder_inside_an_app_folder_is_expected() {
        for line in [
            "find: '/sdcard/Android/obb/com.x/patch': Permission denied",
            "stat: /storage/1234-AB/Android/data/com.x/f: Permission denied",
        ] {
            assert!(app_folder_denied(line), "{line}");
        }
        assert!(!app_folder_denied(
            "find: '/sdcard/Android/media': Permission denied"
        ));
    }

    /// A shell command standing in for one `adb pull`: cmd's on Windows, sh's elsewhere.
    #[cfg(windows)]
    fn cmd(line: &str) -> std::io::Result<std::process::Child> {
        use std::os::windows::process::CommandExt;
        // cmd reads its line itself: Rust's quoting of an argument would reach it as is.
        std::process::Command::new("cmd")
            .raw_arg(format!("/c {line}"))
            .stdout(std::process::Stdio::null())
            .spawn()
    }

    #[cfg(not(windows))]
    fn cmd(line: &str) -> std::io::Result<std::process::Child> {
        std::process::Command::new("sh")
            .args(["-c", line])
            .stdout(std::process::Stdio::null())
            .spawn()
    }

    /// The line that writes `text` into `to`, in the shell [`cmd`] runs.
    fn write_line(text: &str, to: &Path) -> String {
        match cfg!(windows) {
            true => format!("echo {text}> \"{}\"", to.display()),
            false => format!("echo {text} > '{}'", to.display()),
        }
    }

    /// The line that waits half a minute, in the shell [`cmd`] runs.
    const HALF_A_MINUTE: &str = if cfg!(windows) {
        "ping -n 30 127.0.0.1"
    } else {
        "sleep 30"
    };

    #[test]
    fn one_phone_file_comes_from_the_sd_card_when_the_phone_lacks_it() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("clip.mp4");
        let remotes = [
            "/sdcard/DCIM/clip.mp4".to_string(),
            "/storage/AB/DCIM/clip.mp4".into(),
        ];
        let stop = std::sync::atomic::AtomicBool::new(false);

        let r = pull_from_first(&remotes, &to, &stop, STALL, |remote| {
            if remote.starts_with("/sdcard") {
                cmd("exit 1")
            } else {
                cmd(&write_line("video", &to))
            }
        });

        assert_eq!(r, Ok(()));
        assert!(to.is_file());
    }

    #[test]
    fn a_phone_file_on_no_storage_is_said_and_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("clip.mp4");
        let stop = std::sync::atomic::AtomicBool::new(false);

        // Half a file came, then the copy failed.
        let r = pull_from_first(&["/sdcard/clip.mp4".into()], &to, &stop, STALL, |_| {
            cmd(&format!(
                "{} {} exit 1",
                write_line("half", &to),
                if cfg!(windows) { "&" } else { ";" }
            ))
        });

        assert_eq!(r, Err(NOT_PULLED.to_string()));
        assert!(!to.exists());
    }

    #[test]
    fn cancel_ends_a_phone_copy_and_removes_what_came() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("clip.mp4");
        let stop = std::sync::atomic::AtomicBool::new(true);
        let started = std::time::Instant::now();

        // A copy that would take half a minute.
        let r = pull_from_first(&["/sdcard/clip.mp4".into()], &to, &stop, STALL, |_| {
            fs::write(&to, "part").unwrap();
            cmd(HALF_A_MINUTE)
        });

        assert_eq!(r, Err(JobError::Stopped.to_string()));
        assert!(!to.exists());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_phone_copy_that_brings_nothing_more_is_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("clip.mp4");
        let stop = std::sync::atomic::AtomicBool::new(false);
        let started = std::time::Instant::now();

        // Part of the file came, then the phone stopped answering.
        let r = pull_from_first(
            &["/sdcard/clip.mp4".into()],
            &to,
            &stop,
            Duration::from_secs(1),
            |_| {
                fs::write(&to, "part").unwrap();
                cmd(HALF_A_MINUTE)
            },
        );

        assert_eq!(r, Err(NOT_PULLED.to_string()));
        assert!(!to.exists());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// A program that waits for input it is never given would hold the copy until Stop.
    #[cfg(unix)]
    #[test]
    fn a_phone_copy_is_given_no_input_to_wait_for() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let read =
                unattended(std::process::Command::new("sh").args(["-c", "read line"])).status();
            let _ = tx.send(read);
        });
        let ended = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        // `read` at the end of its input gives up at once.
        assert!(!ended.success());
    }

    #[test]
    fn other_users_are_read_from_the_pm_list_users_output() {
        assert!(!has_other_users("Users:\n\tUserInfo{0:Owner:13} running\n"));
        assert!(has_other_users(
            "Users:\n\tUserInfo{0:Owner:13} running\n\tUserInfo{10:Work profile:30} running\n"
        ));
        assert!(has_other_users("\tUserInfo{11:Secure Folder:100}\r\n"));
        assert!(!has_other_users("Unknown command: users\n"));
        assert!(!has_other_users(""));
    }

    #[test]
    fn a_failed_storage_check_keeps_the_phone_and_says_so() {
        let (found, checked) = storages(&|_| String::new());

        assert_eq!(found, [("/sdcard".to_string(), "files".to_string())]);
        assert!(!checked);
    }

    #[test]
    fn every_sd_card_the_phone_lists_is_backed_up() {
        let (found, checked) = storages(&|_| "emulated\nself\n1234-AB\n__pb_end=0\n".into());

        assert_eq!(
            found[1],
            ("/storage/1234-AB".into(), "sdcard_1234-AB".into())
        );
        assert!(checked);
    }

    #[test]
    fn reads_the_app_list() {
        let out = "100 1700000000 com.x /data/app/x/base.apk\n20 1700000000 com.x /data/app/x/split_a.apk\n__pb_end=0\n";
        let (apps, failed) = parse_apps(out).unwrap();
        assert_eq!(apps.len(), 2);
        assert_eq!(
            apps[1],
            (
                20,
                1_700_000_000,
                "com.x".into(),
                "/data/app/x/split_a.apk".into()
            )
        );
        assert!(failed.is_empty());
        assert_eq!(
            parse_apps("__pb_end=0\n"),
            Some((Vec::new(), BTreeSet::new()))
        );
    }

    #[test]
    fn the_helper_app_is_never_saved_as_one_of_the_phones_apps() {
        let out = "100 1700000000 org.phonebackup.companion /data/app/helper/base.apk\n\
                   5 1700000000 com.x /data/app/x/base.apk\n\
                   __pb_app_failed org.phonebackup.companion\n__pb_end=0\n";
        let (apps, failed) = parse_apps(out).unwrap();

        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].2, "com.x");
        assert!(failed.is_empty(), "{failed:?}");
    }

    #[test]
    fn sizes_near_the_largest_number_add_up_without_a_crash() {
        let huge = u64::MAX - 1;
        let out = format!(
            "{huge} 1700000000 com.x /data/app/x/base.apk\n{huge} 1700000000 com.x /data/app/x/split.apk\n__pb_end=0\n"
        );
        let (apks, _) = parse_apps(&out).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut jobs = vec![job(dir.path(), "/sdcard/a", "files/a", 0); 2];
        for j in &mut jobs {
            j.size = huge;
        }

        assert_eq!(apps_size(&apks), u64::MAX);
        assert_eq!(jobs_size(&jobs), u64::MAX);
    }

    /// The question that names every app's `base.apk`.
    #[cfg(unix)]
    const BASES: &str = "list packages -3 -f --user 0";

    /// What `parse_apps` read.
    #[cfg(unix)]
    type AppList = Option<(Vec<Apk>, BTreeSet<String>)>;

    /// A phone on which `APPS` runs in this computer's shell: `/data/app` and the phone's other
    /// folders are in a folder here, and a stand-in for `pm` gives the answers a test wrote down
    /// and fails when it has none, as for an app that is gone.
    #[cfg(unix)]
    struct AppPhone {
        dir: tempfile::TempDir,
    }

    #[cfg(unix)]
    impl AppPhone {
        fn new() -> Self {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            for made in ["bin", "said", "data/app"] {
                fs::create_dir_all(dir.path().join(made)).unwrap();
            }
            let at = dir.path().display();
            let pm = format!(
                "#!/bin/sh\necho \"$*\" >> '{at}/asked'\ncat \"{at}/said/$*\" || exit 1\nif [ -f \"{at}/said/$*.then\" ]; then . \"{at}/said/$*.then\"; fi\n"
            );
            let bin = dir.path().join("bin/pm");
            fs::write(&bin, pm).unwrap();
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
            let phone = Self { dir };
            phone.pm("list packages -3", "");
            phone.pm(BASES, "");
            phone
        }

        /// `text` with its phone paths leading to this phone's folder on this computer.
        fn here(&self, text: &str) -> String {
            let at = self.dir.path().display();
            text.replace("/data/app/", &format!("{at}/data/app/"))
                .replace("/mnt/", &format!("{at}/mnt/"))
        }

        /// Makes `pm` answer `asked` with `said`.
        fn pm(&self, asked: &str, said: &str) {
            fs::write(self.dir.path().join("said").join(asked), self.here(said)).unwrap();
        }

        /// Adds `said` to what `pm` answers to `asked`.
        fn pm_also(&self, asked: &str, said: &str) {
            let answer = self.dir.path().join("said").join(asked);
            let before = fs::read_to_string(&answer).unwrap();
            fs::write(answer, before + &self.here(said)).unwrap();
        }

        /// Runs `line` right after `pm` answered `asked`.
        fn after(&self, asked: &str, line: &str) {
            let then = self.dir.path().join("said").join(format!("{asked}.then"));
            fs::write(then, self.here(line)).unwrap();
        }

        /// Makes a file at `path` that holds its own path.
        fn file(&self, path: &str) {
            let path = PathBuf::from(self.here(path));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, path.to_str().unwrap()).unwrap();
        }

        /// Installs `pkg` with these installers, the base first.
        fn install(&self, pkg: &str, installers: &[&str]) {
            for path in installers {
                self.file(path);
            }
            self.pm_also("list packages -3", &format!("package:{pkg}\n"));
            self.pm_also(BASES, &format!("package:{}={pkg}\n", installers[0]));
            let paths: String = installers
                .iter()
                .map(|p| format!("package:{p}\n"))
                .collect();
            self.pm(&format!("path {pkg}"), &paths);
        }

        /// The app list as the app reads it, in the order of the installers' paths, and what
        /// `pm` was asked for it.
        fn list(&self) -> (AppList, Vec<String>) {
            let asked = self.dir.path().join("asked");
            let _ = fs::remove_file(&asked);
            let bin = self.dir.path().join("bin");
            let out = std::process::Command::new("sh")
                .args(["-c", &self.here(APPS)])
                .env(
                    "PATH",
                    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
                )
                .output()
                .unwrap();
            let mut list = parse_apps(&String::from_utf8_lossy(&out.stdout));
            if let Some((apks, _)) = &mut list {
                apks.sort();
            }
            let asked = fs::read_to_string(asked).unwrap();
            (list, asked.lines().map(String::from).collect())
        }

        /// The app list when `pm path` is asked about every app: the phone names no `base.apk`.
        fn list_by_pm_path(&self) -> AppList {
            let said = self.dir.path().join("said");
            fs::rename(said.join(BASES), said.join("kept")).unwrap();
            let (list, asked) = self.list();
            fs::rename(said.join("kept"), said.join(BASES)).unwrap();
            let paths = asked.iter().filter(|a| a.starts_with("path ")).count();
            let apps = fs::read_to_string(said.join("list packages -3")).unwrap();
            assert_eq!(paths, apps.lines().count(), "{asked:?}");
            list
        }

        /// Checks that the list is the one `pm path` gives, and that `pm path` was asked about
        /// `asked` and no other app.
        fn lists_as_pm_path_does(&self, asked: &[&str]) {
            let (list, said) = self.list();
            assert!(list.is_some());
            assert_eq!(list, self.list_by_pm_path());
            let paths: Vec<&str> = said
                .iter()
                .filter_map(|a| a.strip_prefix("path "))
                .collect();
            assert_eq!(paths, asked);
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_installer_whose_path_has_a_space_is_listed_whole() {
        let phone = AppPhone::new();
        let (base, split) = ("/mnt/my apps/base.apk", "/mnt/my apps/split a.apk");
        phone.install("com.x", &[base, split]);

        let (apks, failed) = phone.list().0.unwrap();

        assert!(failed.is_empty(), "{failed:?}");
        let listed: Vec<(u64, &str, String)> = apks
            .iter()
            .map(|(size, _, pkg, path)| (*size, pkg.as_str(), path.clone()))
            .collect();
        let row = |path: &str| (phone.here(path).len() as u64, "com.x", phone.here(path));
        assert_eq!(listed, [row(base), row(split)]);
    }

    /// `pm` starts slowly on older phones, so 60 apps must not start it 60 times. The folders
    /// are named as Android 6 and Android 11 name them.
    #[cfg(unix)]
    #[test]
    fn the_phones_package_manager_is_not_started_for_each_app() {
        let phone = AppPhone::new();
        for n in 0..30 {
            let old = format!("/data/app/com.old{n}-1");
            phone.install(&format!("com.old{n}"), &[&format!("{old}/base.apk")]);
            let new = format!("/data/app/~~aB_-{n}==/com.new{n}-x=y-Q==");
            let pieces = ["base", "split_config.en", "split_config.arm64_v8a"];
            let pieces = pieces.map(|name| format!("{new}/{name}.apk"));
            phone.install(&format!("com.new{n}"), &pieces.each_ref().map(|p| &p[..]));
            phone.file(&format!("{new}/lib/arm64/libx.so"));
            phone.file(&format!("{new}/base.dm"));
        }

        let (list, asked) = phone.list();

        assert_eq!(asked, ["list packages -3", BASES]);
        let (apks, failed) = list.unwrap();
        assert_eq!((apks.len(), failed.len()), (30 + 90, 0));
        phone.lists_as_pm_path_does(&[]);
    }

    /// Only a folder as Android's installer makes it is taken at its word.
    #[cfg(unix)]
    #[test]
    fn an_app_kept_in_another_way_is_listed_by_its_own_paths() {
        let phone = AppPhone::new();
        phone.install("com.plain", &["/data/app/com.plain-1/base.apk"]);
        phone.install("com.file", &["/data/app/com.file-1.apk"]);
        phone.install("com.asec", &["/mnt/asec/com.asec-1/base.apk"]);
        phone.install("com.card", &["/mnt/expand/57f8/app/com.card-1/base.apk"]);
        phone.install("com.maker", &["/data/app/Maker/Maker.apk"]);
        phone.install("com.named", &["/data/app/Named/base.apk"]);
        phone.install("com.extra", &["/data/app/com.extra-1/base.apk"]);
        phone.file("/data/app/com.extra-1/left over.apk");
        phone.install("com.dir", &["/data/app/com.dir-1/base.apk"]);
        phone.file("/data/app/com.dir-1/split_a.apk/x");

        phone.lists_as_pm_path_does(&[
            "com.file",
            "com.asec",
            "com.card",
            "com.maker",
            "com.named",
            "com.extra",
            "com.dir",
        ]);
        assert_eq!(phone.list().0.unwrap().0.len(), 8);
    }

    /// A shared library, such as the one Chrome uses, may be there in two versions that `pm`
    /// calls by one name.
    #[cfg(unix)]
    #[test]
    fn versions_of_a_library_under_one_name_are_not_mixed() {
        let phone = AppPhone::new();
        for version in ["_1", "_2"] {
            let base = format!("/data/app/~~k==/com.lib{version}-x==/base.apk");
            phone.install("com.lib", &[&base]);
        }

        phone.lists_as_pm_path_does(&["com.lib", "com.lib"]);
    }

    /// The phone lists an app of a work profile too, but `pm path` answers for the main user.
    #[cfg(unix)]
    #[test]
    fn an_app_only_in_a_work_profile_is_still_named_as_not_listed() {
        let phone = AppPhone::new();
        phone.install("com.x", &["/data/app/com.x-1/base.apk"]);
        phone.file("/data/app/com.work-1/base.apk");
        phone.pm_also("list packages -3", "package:com.work\n");

        let (apks, failed) = phone.list().0.unwrap();

        assert_eq!(apks.len(), 1);
        assert_eq!(failed, BTreeSet::from(["com.work".to_string()]));
    }

    /// An update moves the app to a new folder, and removes the old one, here in the middle.
    #[cfg(unix)]
    #[test]
    fn an_app_updated_or_removed_meanwhile_is_not_listed_from_its_old_folder() {
        let phone = AppPhone::new();
        let new = [
            "/data/app/com.x-2/base.apk",
            "/data/app/com.x-2/split_b.apk",
        ];
        phone.install("com.x", &new);
        phone.install("com.gone", &["/data/app/com.gone-1/base.apk"]);
        phone.install("com.y", &["/data/app/com.y-1/base.apk"]);
        for old in ["base", "split_a"] {
            phone.file(&format!("/data/app/com.x-1/{old}.apk"));
        }
        let said = phone.dir.path().join("said");
        let bases = fs::read_to_string(said.join(BASES)).unwrap();
        fs::write(said.join(BASES), bases.replace("com.x-2", "com.x-1")).unwrap();
        fs::remove_file(said.join("path com.gone")).unwrap();
        phone.after(BASES, "rm -r /data/app/com.x-1 /data/app/com.gone-1");

        let (apks, failed) = phone.list().0.unwrap();

        let paths: Vec<&str> = apks.iter().map(|a| a.3.as_str()).collect();
        let [base, split] = new.map(|p| phone.here(p));
        let kept = phone.here("/data/app/com.y-1/base.apk");
        assert_eq!(
            BTreeSet::from_iter(paths),
            BTreeSet::from([&base[..], &split, &kept])
        );
        assert_eq!(failed, BTreeSet::from(["com.gone".to_string()]));
    }

    /// Whatever goes wrong with the phone's answer about the folders, each app is asked about.
    #[cfg(unix)]
    #[test]
    fn a_failed_cut_or_odd_answer_about_the_folders_loses_no_app() {
        let phone = AppPhone::new();
        phone.install("com.x", &["/data/app/com.x-1/base.apk"]);
        phone.install(
            "com.x.pro",
            &[
                "/data/app/com.x.pro-1/base.apk",
                "/data/app/com.x.pro-1/split_a.apk",
            ],
        );
        let whole = phone.list_by_pm_path();
        for said in [
            "",
            "Error: Unknown option: --user\n",
            "package:com.x\npackage:com.x.pro\n",
            "WARNING: linker: odd=com.x\n\n=\npackage:=\npackage:/data/app/=com.x\n",
            "package:/data/app/com.x-1/base.apk=\npackage:/data/app//base.apk=com.x\n",
            // The name cut short is another app's.
            "package:/data/app/com.x.pro-1/base.apk=com.x",
            "package:/data/app/com.x-1/base.apk=com.x.pro\n",
            "package:/data/app/com.x-9/base.apk=com.x\npackage:/data/app/com.x.pro-1/ba",
        ] {
            phone.pm(BASES, said);
            assert_eq!(phone.list().0, whole, "{said:?}");
        }
        phone.pm(BASES, "package:/data/app/com.x-1/base.apk=com.x\n");
        phone.after(BASES, "exit 1");
        let (list, asked) = phone.list();
        assert_eq!(list, whole);
        assert_eq!(asked.len(), 4, "{asked:?}");
    }

    /// The names of the apps are still what decides whether the phone listed its apps at all.
    #[cfg(unix)]
    #[test]
    fn folders_do_not_stand_in_for_a_failed_app_list() {
        let phone = AppPhone::new();
        phone.install("com.x", &["/data/app/com.x-1/base.apk"]);
        phone.after("list packages -3", "exit 1");

        assert_eq!(phone.list().0, None);
    }

    #[cfg(unix)]
    #[test]
    fn an_app_whose_folder_is_shut_is_listed_by_its_own_paths() {
        use std::os::unix::fs::PermissionsExt;
        let phone = AppPhone::new();
        phone.install(
            "com.x",
            &[
                "/data/app/com.x-1/base.apk",
                "/data/app/com.x-1/split_a.apk",
            ],
        );
        let folder = phone.here("/data/app/com.x-1");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o711)).unwrap();
        // A shut folder does not stop root.
        let asked: &[&str] = match fs::read_dir(&folder).is_err() {
            true => &["com.x"],
            false => &[],
        };

        phone.lists_as_pm_path_does(asked);
    }

    #[test]
    fn an_app_with_a_piece_not_listed_is_left_out_whole() {
        let out = "100 1700000000 com.x /data/app/x/base.apk\n__pb_app_failed com.x\r\n5 1700000000 com.y /data/app/y/base.apk\n__pb_end=0\n";

        let (apps, failed) = parse_apps(out).unwrap();

        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].2, "com.y");
        assert_eq!(failed, BTreeSet::from(["com.x".to_string()]));
        assert!(
            apps_unlisted(&failed)
                .ends_with("this app, so it keeps its copy from the last backup: com.x.")
        );
    }

    #[test]
    fn a_failed_or_cut_app_list_is_not_an_empty_one() {
        assert_eq!(parse_apps("__pb_failed\n__pb_end=0\n"), None);
        assert_eq!(
            parse_apps("100 1700000000 com.x /data/app/x/base.apk\n"),
            None
        );
    }

    #[test]
    fn finds_installers_the_phone_no_longer_lists() {
        let dir = PathBuf::from("apps").join("com.x");
        let listed = HashMap::from([(dir.clone(), HashSet::from(["base.apk".to_string()]))]);
        let files = [
            dir.join("base.apk"),
            dir.join("split_config.xxhdpi.apk"),
            dir.join("split_old.apk.pbenc"),
            dir.join("notes.txt"),
            PathBuf::from("apps").join("com.y").join("old.apk"),
        ];
        let stale = stale_apks(files.iter(), &listed, &HashSet::new());
        assert_eq!(
            stale,
            [
                dir.join("split_config.xxhdpi.apk"),
                dir.join("split_old.apk.pbenc")
            ]
        );
    }

    /// An old piece that cannot be moved (another program holds it open) is named in a problem.
    /// Windows only: Linux lets a file be moved while another program has it open.
    #[cfg(windows)]
    #[test]
    fn an_old_piece_that_cannot_be_moved_is_reported() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (held, free) = (
            root.join("apps/com.x/split_a.apk"),
            root.join("apps/com.x/split_b.apk"),
        );
        fs::create_dir_all(held.parent().unwrap()).unwrap();
        fs::write(&held, "a").unwrap();
        fs::write(&free, "b").unwrap();
        let open = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&held)
            .unwrap();
        let rec = Recorder::start(root, "test").unwrap();

        let problems = move_stale(&rec, &[held.clone(), free.clone()]);
        rec.finish();
        drop(open);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("split_a.apk"), "{problems:?}");
        assert!(!free.exists());
    }

    #[test]
    fn old_pieces_stay_when_a_piece_of_that_app_failed() {
        let x = PathBuf::from("apps").join("com.x");
        let y = PathBuf::from("apps").join("com.y");
        let listed = HashMap::from([
            (x.clone(), HashSet::from(["base.apk".to_string()])),
            (y.clone(), HashSet::from(["base.apk".to_string()])),
        ]);
        let files = [x.join("split_old.apk"), y.join("split_old.apk")];
        let base = x.join("base.apk");

        let stale = stale_apks(files.iter(), &listed, &HashSet::from([&base]));

        assert_eq!(stale, [y.join("split_old.apk")]);
    }

    #[test]
    fn piece_list_is_written_only_when_every_piece_arrived() {
        let x = PathBuf::from("apps").join("com.x");
        let y = PathBuf::from("apps").join("com.y");
        let pieces = BTreeMap::from([
            (
                x.clone(),
                vec![("split.apk".to_string(), 7), ("base.apk".to_string(), 12)],
            ),
            (y.clone(), vec![("base.apk".to_string(), 3)]),
        ]);
        let failed_piece = y.join("base.apk");

        let lists = piece_lists(&pieces, &HashSet::from([&failed_piece]));

        assert_eq!(
            lists,
            [(x.join(PIECES), "base.apk\t12\nsplit.apk\t7\n".to_string())]
        );
    }

    #[test]
    fn only_an_apps_own_piece_list_is_one() {
        assert!(is_piece_list("apps/com.x/pieces.txt"));
        assert!(is_piece_list("apps/com.x/pieces.txt.pbenc"));
        assert!(!is_piece_list("files/Docs/pieces.txt"));
        assert!(!is_piece_list("apps/com.x/base.apk"));
    }

    #[test]
    fn every_listed_piece_of_an_app_goes_in_its_list_sealed_or_not() {
        let x = PathBuf::from("apps").join("com.x");
        let apps = HashMap::from([(x.clone(), HashSet::new())]);
        let jobs = [
            Job {
                remote: "/data/app/com.x/base.apk".into(),
                size: 12,
                mtime: 0,
                local: x.join("base.apk.pbenc"),
            },
            Job {
                remote: "/sdcard/a.jpg".into(),
                size: 5,
                mtime: 0,
                local: PathBuf::from("files").join("a.jpg"),
            },
        ];

        let pieces = app_pieces(&jobs, &apps);

        assert_eq!(pieces[&x], [("base.apk".to_string(), 12)]);
        assert_eq!(pieces.len(), 1);
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn counts_path_length_as_windows_does() {
        let cjk = "日".repeat(100);
        // 300 UTF-8 bytes, but 100 UTF-16 units.
        assert!(!too_long(Path::new(&cjk)));
        assert!(too_long(Path::new(&"a".repeat(241))));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn no_path_is_too_long_for_adb_on_linux() {
        assert!(!too_long(Path::new(&"a".repeat(1000))));
    }

    /// A backup folder holding `files` (path, contents) with their sums.
    fn summed(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let mut sums = BTreeMap::new();
        for (rel, body) in files {
            let path = at(dir.path(), rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, body).unwrap();
            sums.insert(BackupRel::new(rel).unwrap(), sha256(&path).unwrap());
        }
        write_sums(dir.path(), &sums).unwrap();
        dir
    }

    /// How many disk steps `job` takes, cutting at each step in turn on a fresh folder from
    /// `setup`.
    fn disk_steps<T>(mut setup: impl FnMut() -> T, job: impl Fn(&T)) -> usize {
        let mut n = 0;
        loop {
            let t = setup();
            let (_, cut) = crate::disk::cut_off(n, crate::disk::After::Fails, || job(&t));
            if !cut {
                return n;
            }
            n += 1;
        }
    }

    /// A damaged checksum list must be written once, with the damaged lines gone, not a second
    /// time: a failed second write would leave the sums of the unchanged personal files out.
    #[test]
    fn a_damaged_checksum_list_is_written_once_before_personal_data() {
        let steps = |damaged: bool| {
            disk_steps(
                move || {
                    let dir = tempfile::tempdir().unwrap();
                    let root = dir.path();
                    fs::create_dir_all(root.join("data")).unwrap();
                    let mut sums = BTreeMap::new();
                    for (rel, body) in [
                        ("data/contacts.txt", "contacts"),
                        ("data/call_log.txt", "calls"),
                    ] {
                        let path = root.join(rel);
                        fs::write(&path, body).unwrap();
                        sums.insert(BackupRel::new(rel).unwrap(), sha256(&path).unwrap());
                    }
                    write_sums(root, &sums).unwrap();
                    if damaged {
                        let list = root.join(CHECKSUMS);
                        let text = fs::read_to_string(&list).unwrap();
                        fs::write(
                            &list,
                            format!(
                                "{text}{}  files/gone.jpg\n{}  files/gone.jpg\n",
                                "1".repeat(64),
                                "2".repeat(64)
                            ),
                        )
                        .unwrap();
                    }
                    let rec = Recorder::start(root, "test").unwrap();
                    let disk = Disk::read(root);
                    let sums = read_sums(root);
                    (dir, rec, disk, sums)
                },
                move |(dir, rec, disk, sums)| {
                    let phone = Tagged(FakePhone::new(&[]));
                    let _ = personal_first(
                        &phone,
                        dir.path(),
                        (sums.clone(), damaged, false),
                        disk,
                        rec,
                        ([true, false, false, false], false),
                        &|_| {},
                    );
                },
            )
        };

        let (good, damaged) = (steps(false), steps(true));
        assert_eq!(
            damaged - good,
            4,
            "only the copy of the old damaged file adds a write: damaged {damaged}, good {good}"
        );
    }

    #[test]
    fn a_stopped_save_says_when_its_checksums_could_not_be_saved_or_read() {
        assert_eq!(sums_save_note(Ok(0)), "");
        let unread = sums_save_note(Ok(2));
        assert!(
            unread.contains("2 files could not be read to save their checksum"),
            "{unread}"
        );
        let lost = sums_save_note(Err(std::io::Error::other("disk full")));
        assert!(
            lost.contains("The checksum file could not be saved (disk full)"),
            "{lost}"
        );
    }

    #[test]
    fn save_sums_reports_a_checksum_file_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(CHECKSUMS)).unwrap();
        let copy = Copied {
            arrived: Vec::new(),
            tried: Vec::new(),
            given_back: Vec::new(),
            errors: Vec::new(),
            ready: HashMap::new(),
            sums: (BTreeMap::new(), false),
            dirty: false,
        };

        let note = copy.save_sums(dir.path(), &[], 0, &|_| {});

        assert!(note.contains("checksum file could not be saved"), "{note}");
    }

    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn save_sums_reports_unread_personal_files_with_the_other_unread_ones() {
        assert_eq!(unread_note(0), "");
        assert_eq!(unread_note(2), format!(" {}", unhashed(2)));
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let clean = Copied {
            arrived: Vec::new(),
            tried: Vec::new(),
            given_back: Vec::new(),
            errors: Vec::new(),
            ready: HashMap::new(),
            sums: (BTreeMap::new(), false),
            dirty: false,
        };
        assert_eq!(
            clean.save_sums(root, &[], 2, &|_| {}),
            format!(" {}", unhashed(2))
        );

        let blocked = root.join("files/blocked.bin");
        fs::create_dir_all(blocked.parent().unwrap()).unwrap();
        fs::write(&blocked, "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
        }
        #[cfg(windows)]
        let _held = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&blocked)
                .unwrap()
        };
        let partly = Copied {
            arrived: Vec::new(),
            tried: vec![blocked.clone()],
            given_back: Vec::new(),
            errors: Vec::new(),
            ready: HashMap::new(),
            sums: (BTreeMap::new(), false),
            dirty: false,
        };
        let note = partly.save_sums(root, &[], 2, &|_| {});
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&blocked, fs::Permissions::from_mode(0o644)).unwrap();
        }

        assert_eq!(note, format!(" {}", unhashed(3)));
    }

    #[test]
    fn a_stop_after_a_checksum_save_error_keeps_the_note() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rec = Recorder::start(root, "test").unwrap();
        let disk = Disk::read(root);
        fs::create_dir_all(root.join(CHECKSUMS)).unwrap();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        let mut copy = Copied {
            arrived: Vec::new(),
            tried: Vec::new(),
            given_back: Vec::new(),
            errors: Vec::new(),
            ready: HashMap::new(),
            sums: (BTreeMap::new(), true),
            dirty: false,
        };
        let mut problems = Vec::new();
        cancel.stop();

        let err = save_end_sums(
            &mut copy,
            root,
            (&[], &[]),
            (&disk, &rec),
            0,
            &mut problems,
            &|_| {},
        )
        .unwrap_err();

        let prefix = format!("{} ", JobError::Stopped);
        assert!(err.starts_with(&prefix), "{err}");
        assert!(err.contains("checksum file could not be saved"), "{err}");
        assert!(
            problems
                .iter()
                .any(|p| p.contains("checksum file could not be saved")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_stop_after_saving_sums_with_unread_files_keeps_the_note() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rec = Recorder::start(root, "test").unwrap();
        let disk = Disk::read(root);
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        let mut copy = Copied {
            arrived: Vec::new(),
            tried: Vec::new(),
            given_back: Vec::new(),
            errors: Vec::new(),
            ready: HashMap::new(),
            sums: (BTreeMap::new(), false),
            dirty: false,
        };
        let mut problems = Vec::new();
        cancel.stop();

        let err = save_end_sums(
            &mut copy,
            root,
            (&[], &[]),
            (&disk, &rec),
            2,
            &mut problems,
            &|_| {},
        )
        .unwrap_err();

        assert_eq!(err, format!("{} {}", JobError::Stopped, unhashed(2)));
        assert!(
            problems
                .iter()
                .any(|p| p.contains("2 files could not be read")),
            "{problems:?}"
        );
    }

    #[test]
    fn stop_mid_copy_keeps_the_sums_of_files_not_replaced() {
        let dir = summed(&[
            ("files/A/a.txt", "a1"),
            ("files/B/b.txt", "b1"),
            ("files/C/c.txt", "c1"),
        ]);
        let root = dir.path();
        let before = read_sums(root);
        let mut phone = FakePhone::new(&[
            ("/sdcard/A/a.txt", "a2 new"),
            ("/sdcard/B/b.txt", "b2 new"),
            ("/sdcard/C/c.txt", "c2 new"),
        ]);
        phone.pulls_before_stop = 1;
        let jobs = ["A/a", "B/b", "C/c"]
            .map(|p| {
                job(
                    root,
                    &format!("/sdcard/{p}.txt"),
                    &format!("files/{p}.txt"),
                    6,
                )
            })
            .to_vec();
        let rec = Recorder::start(root, "test").unwrap();
        let got = copy_files(
            &phone,
            (root, 0),
            jobs,
            (before.clone(), false),
            false,
            &|_| true,
            &rec,
            None,
            &|_| {},
        );
        assert_eq!(got.err(), Some(JobError::Stopped.to_string()));
        let sums = read_sums(root);
        let a = at(root, "files/A/a.txt");
        assert_eq!(fs::read_to_string(&a).unwrap(), "a2 new");
        assert_eq!(sums["files/A/a.txt"], sha256(&a).unwrap());
        assert_eq!(sums["files/B/b.txt"], before["files/B/b.txt"]);
        assert_eq!(sums["files/C/c.txt"], before["files/C/c.txt"]);
    }

    #[test]
    fn a_stop_mid_copy_keeps_the_note_of_personal_files_left_unread() {
        let dir = summed(&[
            ("files/A/a.txt", "a1"),
            ("files/B/b.txt", "b1"),
            ("files/C/c.txt", "c1"),
        ]);
        let root = dir.path();
        let before = read_sums(root);
        let mut phone = FakePhone::new(&[
            ("/sdcard/A/a.txt", "a2 new"),
            ("/sdcard/B/b.txt", "b2 new"),
            ("/sdcard/C/c.txt", "c2 new"),
        ]);
        phone.pulls_before_stop = 1;
        let jobs = ["A/a", "B/b", "C/c"]
            .map(|p| {
                job(
                    root,
                    &format!("/sdcard/{p}.txt"),
                    &format!("files/{p}.txt"),
                    6,
                )
            })
            .to_vec();
        let rec = Recorder::start(root, "test").unwrap();

        let got = copy_files(
            &phone,
            (root, 2),
            jobs,
            (before, false),
            false,
            &|_| true,
            &rec,
            None,
            &|_| {},
        );

        assert_eq!(
            got.err(),
            Some(format!("{}{}", JobError::Stopped, unread_note(2)))
        );
    }

    /// An app update cut off at each step on this computer, once a piece of it cannot take its
    /// place, with nothing working after: a piece whose older copy could not come back has the
    /// new one in its place, so it never gets the older copy's sum back.
    #[test]
    fn an_app_piece_not_put_back_never_gets_its_older_sum_back() {
        use crate::disk::{After, cut_off};
        let mut not_put_back = 0;
        for n in 0.. {
            let dir = summed(&[
                ("apps/com.x/base.apk", "old base"),
                ("apps/com.x/split.apk", "old split"),
            ]);
            let root = dir.path();
            let before = read_sums(root);
            let phone = FakePhone::new(&[
                ("/data/app/com.x/base.apk", "new base!"),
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
            let rec = Recorder::start(root, "test").unwrap();

            let (got, cut) = cut_off(n, After::Fails, || {
                copy_files(
                    &phone,
                    (root, 0),
                    jobs,
                    (before.clone(), false),
                    false,
                    &|_| true,
                    &rec,
                    None,
                    &|_| {},
                )
            });

            if let Ok(copy) = got {
                not_put_back += copy
                    .errors
                    .iter()
                    .filter(|e| e.contains("could not be put back"))
                    .count();
                let _ = copy.save_sums(root, &[], 0, &|_| {});
                for (key, sum) in read_sums(root) {
                    let now = sha256(&root.at(&key)).unwrap();
                    assert_eq!(sum, now, "step {n}: {key} has another file's sum");
                }
            }
            if !cut {
                break;
            }
        }
        assert!(not_put_back > 0, "no step left a piece not put back");
    }

    #[test]
    fn a_copied_file_moves_its_old_copy_into_history() {
        let dir = summed(&[("files/A/a.txt", "old")]);
        let root = dir.path();
        let before = read_sums(root);
        let phone = FakePhone::new(&[("/sdcard/A/a.txt", "newer"), ("/sdcard/A/b.txt", "bb")]);
        let jobs = vec![
            job(root, "/sdcard/A/a.txt", "files/A/a.txt", 5),
            job(root, "/sdcard/A/b.txt", "files/A/b.txt", 2),
        ];
        let rec = Recorder::start(root, "test").unwrap();
        let existed = |p: &Path| p.ends_with("a.txt");
        let got = copy_files(
            &phone,
            (root, 0),
            jobs,
            (before.clone(), false),
            false,
            &existed,
            &rec,
            None,
            &|_| {},
        )
        .unwrap();
        assert_eq!(got.arrived.len(), 2);
        rec.finish();
        let runs = crate::library::runs(root);
        assert_eq!(runs[0].replaced.len(), 1);
        assert_eq!(runs[0].replaced[0].path, "files/A/a.txt");
        assert_eq!(runs[0].added, [(BackupRel::fixed("files/A/b.txt"), 2)]);
    }

    #[test]
    fn the_sums_saved_at_the_end_are_those_of_every_file_as_it_is() {
        let dir = summed(&[
            ("files/A/a.txt", "old"),
            ("files/A/c.txt", "kept"),
            ("files/B/d.txt", "not copied"),
        ]);
        let root = dir.path();
        let before = read_sums(root);
        let disk = Disk::read(root);
        let phone = FakePhone::new(&[("/sdcard/A/a.txt", "newer"), ("/sdcard/A/b.txt", "bb")]);
        let jobs = vec![
            job(root, "/sdcard/A/a.txt", "files/A/a.txt", 5),
            job(root, "/sdcard/A/b.txt", "files/A/b.txt", 2),
        ];
        let rec = Recorder::start(root, "test").unwrap();
        let mut copy = copy_files(
            &phone,
            (root, 0),
            jobs,
            (before, false),
            false,
            &|p: &Path| p.ends_with("a.txt"),
            &rec,
            None,
            &|_| {},
        )
        .unwrap();
        let known: Vec<PathBuf> = ["files/A/a.txt", "files/A/b.txt", "files/A/c.txt"]
            .iter()
            .map(|p| at(root, p))
            .collect();

        let (unread, saved) = copy
            .save_sums_after(root, &[], &known, &disk, &rec, &|_| {})
            .unwrap();

        assert_eq!(unread, 0);
        assert_eq!(saved, read_sums(root));
        // d.txt was not looked at this run, and keeps its sum.
        let want: BTreeMap<BackupRel, String> = [
            "files/A/a.txt",
            "files/A/b.txt",
            "files/A/c.txt",
            "files/B/d.txt",
        ]
        .iter()
        .map(|p| (BackupRel::new(p).unwrap(), sha256(&at(root, p)).unwrap()))
        .collect();
        assert_eq!(saved, want);
    }

    #[test]
    fn a_sealed_copy_is_compared_by_the_size_inside_it() {
        let dir = tempfile::tempdir().unwrap();
        let key = crypt::Key::random();
        let photo = dir.path().join("a.jpg.pbenc");
        fs::write(
            &photo,
            crate::store::seal_for_test(&key, "a.jpg", b"photo bytes"),
        )
        .unwrap();
        let meta = fs::metadata(&photo).unwrap();
        let mtime = crate::backup::local::stamp(&meta).1;
        let job = |size| Job {
            remote: "/sdcard/DCIM/a.jpg".into(),
            size,
            mtime,
            local: photo.clone(),
        };
        assert!(!crate::backup::local::needs_copy(&job(11)));
        assert!(crate::backup::local::needs_copy(&job(12)));
    }

    #[test]
    fn a_protected_photo_goes_back_to_the_phone_under_its_own_name_and_size() {
        use crate::password::{Scope, set_password};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files/DCIM")).unwrap();
        set_password(root, "pw", Scope::All).unwrap();
        crate::store::write_file(root, &root.join("files/DCIM/a.jpg"), b"photo bytes").unwrap();
        let (jobs, _) = crate::restore::saved_files(root, None).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].remote, "/sdcard/DCIM/a.jpg");
        assert_eq!(jobs[0].size, 11);
        assert_eq!(jobs[0].local, root.join("files/DCIM/a.jpg.pbenc"));
        crate::password::forget(root);
    }

    /// Back up and restore a real phone or emulator. Run with `cargo phone` after setting
    /// PB_E2E_SERIAL (such as emulator-5554). They expect the files that docs/e2e-seed.sh puts in
    /// /sdcard/E2E and touch only that folder on the phone. They set Stop, so they run one at a
    /// time.
    #[test]
    fn the_contacts_card_is_not_written_when_the_text_fails() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        fs::create_dir_all(data.join("contacts.txt")).unwrap();
        let rec = Recorder::start(dir.path(), "test").unwrap();
        let rows = "Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/phone_v2, display_name=Ann, data1=555\n";
        let mut written = Vec::new();

        let saved = write_kind(&rec, &data, "contacts.txt", rows, Some("[]"), &mut written);
        rec.finish();

        assert!(saved.is_err());
        assert_eq!(written, [data.join("contacts.json")]);
        assert!(!data.join("contacts.vcf").exists());
    }

    #[test]
    fn rows_followed_by_a_provider_error_are_not_saved() {
        let said = "Row: 0 address=1, date=5, type=1, body=hi\n\n__pb_end=1\n";

        assert_eq!(complete(said), None);
    }

    /// Runs the query line on this computer's shell, with `content` printing a row and then
    /// ending with `code` and no error text, as when the phone kills it.
    #[cfg(unix)]
    #[test]
    fn a_query_killed_with_no_error_text_is_not_saved() {
        let run = |code: u8| {
            let line = format!(
                "content() {{ echo 'Row: 0 a=1'; return {code}; }}; {}",
                ended("content query --uri content://sms")
            );
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(line)
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap()
        };

        assert_eq!(complete(&run(0)), Some("Row: 0 a=1\n"));
        assert_eq!(complete(&run(137)), None);
    }

    #[test]
    fn a_list_without_its_end_line_is_not_saved() {
        let said = "Row: 0 address=1, date=5, type=1, body=hi\nRow: 1 address=2, date=6, ";

        assert_eq!(complete(said), None);
    }

    #[test]
    fn an_empty_provider_still_counts_as_saved() {
        let said = "No result found.\n\n__pb_end=0\n";

        assert!(complete(said).is_some_and(listed));
    }

    #[test]
    fn a_whole_list_is_kept_as_the_phone_printed_it() {
        let rows = "Row: 0 address=1, date=5, type=1, body=two\r\nlines\r\n";

        assert_eq!(complete(&format!("{rows}\r\n__pb_end=0\r\n")), Some(rows));
    }

    mod speed {
        use super::*;
        use crate::library::{HISTORY, prune};
        use std::time::Instant;

        /// The path inside a backup of made-up file `i`.
        fn file(i: usize) -> String {
            format!("files/DCIM/{:03}/IMG_{i:06}.jpg", i / 1000)
        }

        /// What a backup reads and writes on this computer around the copy, on a made-up backup
        /// of 100,000 files and 50 past runs: the walk of its folder, its checksum file, the
        /// records of its runs (read when the run starts and when it notes what is gone), the
        /// checksum file saved at the end and the removal of its 10 oldest versions.
        #[test]
        #[ignore = "timing run"]
        fn getting_ready_on_a_backup_of_100_000_files_and_50_runs() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut sums = BTreeMap::new();
            for i in 0..100_000 {
                let path = at(root, &file(i));
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, b"x").unwrap();
                sums.insert(BackupRel::new(&file(i)).unwrap(), format!("{i:064x}"));
            }
            write_sums(root, &sums).unwrap();
            // The first run added 60,000 files, each later one 800 and kept 100 older copies.
            for n in 1..=50usize {
                let name = format!("2026-01-{:02}_{:06}", n % 28 + 1, n);
                let rec = Recorder::named(root, &name, n as i64);
                let (from, added) = if n == 1 {
                    (0, 60_000)
                } else {
                    (60_000 + (n - 2) * 800, 800)
                };
                for i in from..from + added {
                    rec.added(&at(root, &file(i)), 1);
                }
                let kept = root.join(HISTORY).join(&name).join("files");
                fs::create_dir_all(&kept).unwrap();
                for k in 0..100 {
                    fs::write(kept.join(format!("old_{k}.jpg")), b"x").unwrap();
                }
                rec.gone(
                    (0..20)
                        .map(|g| BackupRel::new(&file(n * 20 + g)).unwrap())
                        .collect(),
                );
                assert!(rec.finish().is_none());
            }

            let started = Instant::now();
            let (disk, _) = Disk::read_and_clean(root, &|_| {});
            let walk = started.elapsed();
            let started = Instant::now();
            let sum_file = load_sum_file(root).unwrap();
            let sum_read = started.elapsed();
            let started = Instant::now();
            let rec = Recorder::start(root, "USB or Wi-Fi").unwrap();
            let start = started.elapsed();
            let started = Instant::now();
            rec.gone(gone_from(
                root,
                &sum_file.sums,
                &["files".to_string()],
                &HashSet::new(),
            ));
            let gone = started.elapsed();
            let started = Instant::now();
            write_sums(root, &sum_file.sums).unwrap();
            let sum_save = started.elapsed();
            assert!(rec.finish().is_none());
            let started = Instant::now();
            let pruned = prune(root, Some(40), None).unwrap();
            let prune = started.elapsed();

            assert!(disk.files.len() > 100_000);
            assert_eq!((sum_file.sums.len(), pruned), (100_000, 10));
            println!(
                "ready: 100,000 files, 50 runs: walk {walk:?}, checksum file read {sum_read:?}, run records at start {start:?}, gone at end {gone:?}, checksum file saved {sum_save:?}, 10 oldest versions removed {prune:?}"
            );
        }
    }

    mod on_phone {
        use super::super::*;
        use crate::backup::checksums::verify;
        use crate::backup::local::pulling;
        use crate::backup::report::REPORT;
        use crate::job::Cancel;
        use crate::library::{file_as_of, runs};
        use crate::password::{Scope, forget, protect, set_password, unlock, unprotect};
        use crate::phone::sh_quote;
        use crate::phone::{AdbDevice, Phone, adb, detect, shell, shell_each};
        use crate::restore::{backup_files, restore_apps, restore_files, restore_version};
        use crate::store::{is_sealed, read_text};
        use crate::words::files;
        use std::collections::BTreeSet;
        use std::time::Duration;

        fn serial() -> String {
            std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL")
        }

        fn phone() -> AdbDevice {
            AdbDevice::new(serial())
        }

        fn quiet(_: Msg) {}

        /// A file on the phone as it is. `adb shell` on Android 6 ends its lines with "\r\n".
        fn read_on_phone(serial: &str, path: &str) -> String {
            let mut cat = adb();
            cat.args(["-s", serial, "exec-out", &format!("cat '{path}'")]);
            String::from_utf8(crate::phone::run(cat)).unwrap()
        }

        /// Whether the phone holds the seed's picture message.
        fn has_seeded_mms(serial: &str) -> bool {
            shell(
                serial,
                "content query --uri content://mms --projection _id --where \"sub='E2E'\"",
            )
            .contains("Row:")
        }

        /// The older way of reading contacts, used when the helper does not start, gives the
        /// same rows with its end line as without.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn shell_contacts_list_ends_with_its_marker() {
            let (_, _, contacts) = QUERIES[0];

            let said = shell(&serial(), &ended(contacts));

            let list = complete(&said).expect("the end line, saying no error");
            assert!(list.starts_with("Row:"), "{said}");
            assert_eq!(list, shell(&serial(), contacts));
        }

        /// The quick folder list names the same top folders as the whole listing, including a
        /// top folder whose name has a quote, a space, a `$` and a non-ASCII letter.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn the_folders_to_choose_from_are_the_ones_the_whole_listing_finds() {
            let folder = "E2E top's $x é";
            let path = format!("/sdcard/{folder}");
            shell(
                &serial(),
                &format!(
                    "mkdir -p {} && echo x > {}",
                    sh_quote(&path),
                    sh_quote(&format!("{path}/small.txt"))
                ),
            );
            let folders = read_folders(&phone());
            let sizes = read_sizes(&phone(), true);
            shell(&serial(), &format!("rm -rf {}", sh_quote(&path)));
            let (folders, (files, _)) = (folders.unwrap(), sizes.unwrap());

            assert!(folders.names.iter().any(|f| f == folder), "{folders:?}");
            assert!(folders.names.iter().any(|f| f == "E2E"), "{folders:?}");
            let wrong: Vec<&str> = files
                .iter()
                .map(|(p, _)| p.split_once('/').map_or("", |(top, _)| top))
                .filter(|top| !folders.names.iter().any(|f| f == top))
                .collect();
            assert!(wrong.is_empty(), "{wrong:?} are not in {folders:?}");
        }

        /// The app list, which looks into the apps' folders, names the same installers as
        /// `pm path` does app by app, and Android lets it look into them. The helper is on the
        /// phone meanwhile, as a fresh emulator has no app of its own.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn the_app_list_names_the_installers_pm_path_names() {
            let serial = serial();
            let helper = phone().helper(helper::Put::Fresh, &|_| {}).unwrap();
            let said = shell(&serial, APPS);
            // Without `pm path`, only the apps read from their folders are left.
            let from_folders = shell(&serial, &APPS.replace("pm path", "false"));
            let apps = shell(&serial, "pm list packages -3");
            let mut wanted = Vec::new();
            for pkg in apps
                .lines()
                .filter_map(|l| l.trim().strip_prefix("package:"))
            {
                let paths = shell(&serial, &format!("pm path {pkg}"));
                for path in paths.lines().filter_map(|l| l.strip_prefix("package:")) {
                    wanted.push(format!("{pkg} {}", path.trim_end()));
                }
            }
            drop(helper);

            // Read line by line, as `parse_apps` leaves the helper out.
            let installers = |said: &str| -> Vec<String> {
                let lines = said.lines().map(|l| l.trim_end_matches('\r'));
                let mut all: Vec<String> = lines
                    .filter_map(|l| parse_stat(l).map(|(_, _, rest)| rest.to_string()))
                    .collect();
                all.sort();
                all
            };
            wanted.sort();
            assert!(!wanted.is_empty(), "{apps}");
            assert_eq!(installers(&said), wanted, "{said}");
            assert!(parse_apps(&said).is_some(), "{said}");
            let read = installers(&from_folders);
            println!(
                "{} installers, {} read from folders",
                wanted.len(),
                read.len()
            );
            assert!(
                read.iter()
                    .any(|l| l.starts_with("org.phonebackup.companion ")),
                "{from_folders}"
            );
        }

        /// The files under files/E2E that the backup's report lists as copied by its latest run,
        /// with `/` between folders.
        fn copied_in_e2e(root: &Path) -> Vec<String> {
            copied_under(root, "E2E")
        }

        /// The files under files/`top` that the backup's report lists as copied by its latest
        /// run, with `/` between folders.
        fn copied_under(root: &Path, top: &str) -> Vec<String> {
            let report = fs::read_to_string(root.join(REPORT)).unwrap();
            let Some((_, list)) = report.split_once("\nCopied (") else {
                return Vec::new();
            };
            list.lines()
                .skip(1)
                .take_while(|l| !l.trim().is_empty())
                .map(|l| l.replace('\\', "/"))
                .filter(|l| l.starts_with(&format!("files/{top}/")))
                .collect()
        }

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn backs_up_and_restores_the_seeded_files() {
            let serial = serial();
            let tmp = tempfile::tempdir().unwrap();
            let dest = tmp.path();
            let all = Pick::default();
            // A phone has apps of its own to save; a fresh emulator may have none. The
            // helper app this backup installs is not one of them.
            let has_apps = shell(&serial, "pm list packages -3")
                .lines()
                .any(|l| !l.trim().is_empty() && l.trim() != "package:org.phonebackup.companion");
            let first = adb_backup(&phone(), "E2E", dest, all.clone(), &quiet).unwrap();
            println!(
                "first: files {} copied {} errors {:?} data {:?}",
                first.files, first.copied, first.errors, first.data
            );
            // Only the note that the ID file was saved, on a phone backed up for the first time.
            assert!(
                first.notes.iter().all(|n| n == tag::SAVED_ON_PHONE),
                "{:?}",
                first.notes
            );
            assert!(first.problems.is_empty(), "{:?}", first.problems);
            let report = fs::read_to_string(first.root.join(REPORT)).unwrap();
            assert!(
                report.contains(
                    &["files", "E2E", "Camera", "IMG.jpg"]
                        .iter()
                        .collect::<PathBuf>()
                        .display()
                        .to_string()
                ),
                "{report}"
            );
            assert!(first.errors.is_empty(), "{:?}", first.errors);
            let e2e = first.root.join("files").join("E2E");
            for (name, body) in [
                // Shared storage ignores case, so img.jpg replaced IMG.jpg on the phone itself.
                ("Camera/IMG.jpg", "two2\n"),
                ("Docs/it's $x.txt", "q\n"),
                ("Docs/trailing dot_", "d\n"),
                ("Docs/_CON.txt", "e\n"),
                ("Docs/ünïcødé 日本.txt", "u\n"),
                ("Docs/empty.bin", ""),
                ("Docs/ leading space.txt", "lead\n"),
                ("Docs/-dash.txt", "dash\n"),
                ("sp ace dir/x y.txt", "s\n"),
                ("many/f450.txt", "450\n"),
            ] {
                assert_eq!(
                    fs::read_to_string(e2e.join(name)).unwrap_or_else(|e| panic!("{name}: {e}")),
                    body,
                    "{name}"
                );
            }
            assert!(!e2e.join(".thumbnails").exists());
            assert_eq!(
                fs::metadata(e2e.join("Camera/big.bin")).unwrap().len(),
                20 << 20
            );
            let deep: PathBuf = (1..=12)
                .fold(e2e.join("deep"), |p, i| {
                    p.join(format!("folder_with_a_fairly_long_name_{i}"))
                })
                .join("deepfile.txt");
            assert_eq!(fs::read_to_string(&deep).unwrap(), "deep\n");
            assert_eq!(first.root.join("apps").is_dir(), has_apps);
            let vcf = fs::read_to_string(first.root.join("data").join("contacts.vcf")).unwrap();
            assert!(vcf.contains("TEL:+1 555 0100"));
            let data = first.root.join("data");
            let read = |name: &str| fs::read_to_string(data.join(name)).unwrap_or_default();
            assert!(read("calendar.txt").contains("title=E2E dentist"));
            // Android 6 does not let the shell add messages, so there the seeded picture
            // message may be missing.
            if has_seeded_mms(&serial) {
                let mms = read("mms.txt");
                assert!(
                    mms.contains("text=Hello from MMS") && mms.contains("address=+15550100"),
                    "{mms}"
                );
                let pic = fs::read_dir(data.join("mms"))
                    .unwrap()
                    .flatten()
                    .find(|e| e.file_name().to_string_lossy().ends_with("_e2e.jpg"))
                    .expect("the picture of the picture message");
                // What the phone itself reads for the part. Android 6's content tool cannot write,
                // so there the seeded picture is empty.
                let id = pic
                    .file_name()
                    .to_string_lossy()
                    .split('_')
                    .next()
                    .unwrap()
                    .to_string();
                let mut read = crate::phone::adb();
                read.args([
                    "-s",
                    &serial,
                    "exec-out",
                    &format!("content read --uri content://mms/part/{id}"),
                ]);
                let on_phone = crate::phone::run(read);
                assert_eq!(fs::read(pic.path()).unwrap(), on_phone);
                if !on_phone.is_empty() {
                    assert_eq!(on_phone, b"JPEGDATA\n");
                }
                // The Read page finds the message and its saved attachment.
                let book = crate::export::book_as_of(&first.root, None).unwrap();
                let said = book
                    .threads
                    .iter()
                    .flat_map(|t| &t.messages)
                    .find(|m| m.text == "Hello from MMS")
                    .expect("the picture message in a conversation");
                assert_eq!(said.files.len(), 1);
                assert_eq!(said.files[0].1.as_deref(), Some(pic.path().as_path()));
            }
            let wa = e2e.join("WhatsApp/Media/WhatsApp Images");
            assert!(wa.join("IMG-received.jpg").exists());
            assert!(wa.join("Sent/IMG-sent.jpg").exists() && !e2e.join(".cache").exists());
            assert!(!e2e.join("WhatsApp/Media/WhatsApp Stickers").exists());

            let sums = fs::read_to_string(first.root.join(CHECKSUMS)).unwrap();
            assert!(sums.contains("  files/E2E/Docs/_CON.txt\n"), "{sums}");
            assert!(sums.contains("  data/contacts.vcf\n"), "{sums}");
            assert!(!sums.contains(&format!("  {REPORT}\n")), "{sums}");

            // Sizes before a backup see the same files, without the junk.
            let (sizes, apps) = read_sizes(&AdbDevice::new(serial.as_str()), true).unwrap();
            assert_eq!(apps > 0, has_apps);
            assert!(sizes.contains(&("E2E/Camera/big.bin".into(), 20 << 20)));
            assert!(!sizes.iter().any(|(p, _)| p.starts_with("E2E/.cache/")));

            // Only one folder, only documents, nothing over 1 MB.
            let some = Pick {
                apps: false,
                data: false,
                folders: BTreeSet::from(["E2E".to_string()]),
                kinds: [false, false, false, true, false],
                max_size: Some(1_000_000),
                ..Pick::default()
            };
            let other = tempfile::tempdir().unwrap();
            let part = adb_backup(&phone(), "E2E", other.path(), some, &quiet).unwrap();
            let held = backup_files(&part.root, None).unwrap();
            assert!(held.iter().all(|(p, ..)| {
                p.starts_with(part.root.join("files").join("E2E"))
                    && p.extension().is_some_and(|e| e == "txt")
            }));
            assert_eq!(held.len(), part.files);
            assert!(part.root.join("files/E2E/Docs/a_b.txt").exists());

            // The emulator adds and removes files and app updates of its own between backups, so
            // totals move by themselves: only the seeded E2E files are checked, by name, from the
            // report's list of what each backup copied. Unchanged, none is copied again.
            let again = adb_backup(&phone(), "E2E", dest, all.clone(), &quiet).unwrap();
            assert!(again.errors.is_empty(), "{:?}", again.errors);
            assert_eq!(copied_in_e2e(&again.root), Vec::<String>::new());
            let sums_now = fs::read_to_string(first.root.join(CHECKSUMS)).unwrap();
            assert!(
                sums.lines().all(|l| sums_now.lines().any(|n| n == l)),
                "{sums_now}"
            );
            let msg = verify(&first.root, &quiet).unwrap();
            assert!(msg.starts_with("All "), "{msg}");

            // A file that changed on the phone replaces the old copy whole.
            shell(&serial, "echo changed > /sdcard/E2E/Docs/-dash.txt");
            let changed = adb_backup(&phone(), "E2E", dest, all.clone(), &quiet).unwrap();
            assert!(changed.errors.is_empty(), "{:?}", changed.errors);
            assert_eq!(copied_in_e2e(&changed.root), ["files/E2E/Docs/-dash.txt"]);
            assert_eq!(
                fs::read_to_string(e2e.join("Docs/-dash.txt")).unwrap(),
                "changed\n"
            );
            assert!(!pulling(&first.root).exists());
            let msg = verify(&first.root, &quiet).unwrap();
            assert!(msg.starts_with("All "), "{msg}");

            // Restore: delete some files on the phone, then bring them back.
            let deep_remote = (1..=12).fold("/sdcard/E2E/deep".to_string(), |p, i| {
                format!("{p}/folder_with_a_fairly_long_name_{i}")
            }) + "/deepfile.txt";
            let gone = [
                "/sdcard/E2E/Docs/it's $x.txt",
                "/sdcard/E2E/Docs/ünïcødé 日本.txt",
                "/sdcard/E2E/Docs/empty.bin",
                "/sdcard/E2E/many/f7.txt",
                "/sdcard/E2E/Docs/CON.txt",
                "/sdcard/E2E/Docs/trailing dot.",
                &deep_remote,
            ];
            shell_each(&serial, "rm -f", &gone);
            // adb shell on Windows turns LF into CRLF.
            let sh = |cmd: &str| shell(&serial, cmd).replace("\r\n", "\n");
            // Choosing files restores only those.
            let one = HashSet::from([first.root.join("files/E2E/many/f7.txt")]);
            let (msg, _) =
                restore_files(&phone(), &first.root, Some(&one), None, true, &quiet).unwrap();
            assert!(msg.starts_with("Files: will copy 1 file ("), "{msg}");
            let (msg, _) = restore_files(&phone(), &first.root, None, None, true, &quiet).unwrap();
            assert!(
                msg.starts_with(&format!("Files: will copy {} (", files(gone.len()))),
                "{msg}"
            );
            let (msg, failed) =
                restore_files(&phone(), &first.root, None, None, false, &quiet).unwrap();
            println!("restore: {msg}");
            assert_eq!(failed, 0, "{msg}");
            assert!(
                msg.starts_with(&format!("Copied {} back", files(gone.len()))),
                "{msg}"
            );
            assert_eq!(sh("cat '/sdcard/E2E/Docs/it'\\''s $x.txt'"), "q\n");
            assert_eq!(
                sh("cat '/sdcard/E2E/Docs/CON.txt' '/sdcard/E2E/Docs/trailing dot.'"),
                "e\nd\n"
            );
            assert_eq!(sh(&format!("cat {}", sh_quote(&deep_remote))), "deep\n");
            // Windows-safe names stay on the computer, never copied back as extra files.
            assert_eq!(sh("ls /sdcard/E2E/Docs | grep -c -e _CON -e 'dot_'"), "0\n");
            let (msg, _) = restore_files(&phone(), &first.root, None, None, false, &quiet).unwrap();
            assert!(msg.starts_with("Copied 0 files back"), "{msg}");
            // Every saved app is still installed, so nothing is reinstalled.
            if has_apps {
                let (msg, _) = restore_apps(&phone(), &first.root, None, true, &quiet).unwrap();
                assert_eq!(msg, "Apps: every saved app is already on the phone.");
                let (msg, _) = restore_apps(&phone(), &first.root, None, false, &quiet).unwrap();
                assert!(msg.starts_with("Installed 0 of"), "{msg}");
            }
        }

        /// Needs the same emulator on USB (PB_E2E_SERIAL) and on TCP (`adb connect 127.0.0.1:5555`).
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn stop_and_unplug_leave_no_half_files_and_a_phone_is_listed_once() {
            let tcp = "127.0.0.1:5555";
            let adb_count = || {
                detect()
                    .iter()
                    .filter(|p| matches!(p, Phone::Adb { .. }))
                    .count()
            };
            assert_eq!(adb_count(), 1, "one phone on USB and TCP is listed once");

            let tmp = tempfile::tempdir().unwrap();
            let dest = tmp.path();
            let pick = Pick {
                apps: false,
                data: false,
                ..Pick::default()
            };
            // Interrupt after the first folder is copied, not after a fixed time: a fast phone
            // finishes the whole seed before any timer fires.
            fn after_first_folder(act: impl Fn()) -> impl Fn(Msg) {
                let seen = std::cell::Cell::new(0);
                move |m| {
                    if matches!(m, Msg::Progress { .. }) {
                        seen.set(seen.get() + 1);
                        if seen.get() == 2 {
                            act();
                        }
                    }
                }
            }
            // Stop is pressed for this backup only; the ones below get buttons of their own.
            let r = {
                let cancel = Cancel::new();
                let _job = cancel.enter();
                adb_backup(
                    &phone(),
                    "E2E",
                    dest,
                    pick.clone(),
                    &after_first_folder(|| cancel.stop()),
                )
            };
            assert_eq!(r.err(), Some(JobError::Stopped.to_string()));
            // The phone list keeps working after a stopped job.
            assert_eq!(adb_count(), 1, "still listed once after Stop");

            let unplug = || {
                let _ = adb().args(["disconnect", tcp]).output();
            };
            let other = tempfile::tempdir().unwrap();
            let r = adb_backup(
                &AdbDevice::new(tcp),
                "E2E",
                other.path(),
                pick.clone(),
                &after_first_folder(unplug),
            );
            assert_eq!(r.err(), Some(JobError::Disconnected.to_string()));
            // Plugged back in, for the tests that use the phone over TCP.
            let _ = adb().args(["connect", tcp]).output();
            // Interrupted copies are never mistaken for finished ones.
            let again = adb_backup(&phone(), "E2E", other.path(), pick.clone(), &quiet).unwrap();
            assert!(
                again.errors.is_empty() && again.copied > 0,
                "{:?}",
                again.errors
            );
            let msg = verify(&again.root, &quiet).unwrap();
            assert!(msg.starts_with("All "), "{msg}");
        }

        /// Backs up three times with a file changed on the phone in between, then restores the
        /// first version: its copy of the file comes back, and history holds each replaced copy.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn history_keeps_every_version() {
            let serial = serial();
            let tmp = tempfile::tempdir().unwrap();
            let dest = tmp.path();
            let pick = Pick {
                apps: false,
                data: false,
                folders: ["E2E".to_string()].into(),
                ..Pick::default()
            };
            let put = |text: &str| {
                shell(
                    &serial,
                    &format!("echo {text} > /sdcard/E2E/Docs/history.txt"),
                );
                // The phone sets the file time itself, so the next change must be over 2 s later.
                std::thread::sleep(Duration::from_secs(3));
            };
            put("first");
            let one = adb_backup(&phone(), "E2E", dest, pick.clone(), &quiet).unwrap();
            put("second");
            adb_backup(&phone(), "E2E", dest, pick.clone(), &quiet).unwrap();
            put("third");
            adb_backup(&phone(), "E2E", dest, pick.clone(), &quiet).unwrap();
            let root = one.root;
            let runs = runs(&root);
            assert_eq!(runs.len(), 3, "{runs:?}");
            let path = "files/E2E/Docs/history.txt";
            let text = |v: Option<&str>| {
                fs::read_to_string(file_as_of(&root, v, path).unwrap().unwrap()).unwrap()
            };
            assert_eq!(text(Some(&runs[0].name)), "first\n");
            assert_eq!(text(Some(&runs[1].name)), "second\n");
            assert_eq!(text(None), "third\n");
            // Unchanged files are not copied into history.
            let sizes: u64 = runs.iter().flat_map(|r| &r.replaced).map(|r| r.size).sum();
            assert_eq!(sizes, 13);

            shell(&serial, "rm /sdcard/E2E/Docs/history.txt");
            let only: HashSet<PathBuf> = backup_files(&root, Some(&runs[0].name))
                .unwrap()
                .into_iter()
                .map(|f| f.0)
                .filter(|f| f.ends_with("history.txt"))
                .collect();
            assert_eq!(only.len(), 1);
            let files_only = Pick {
                apps: false,
                ..Pick::default()
            };
            let (said, failed) = restore_version(
                &phone(),
                "E2E",
                &root,
                files_only,
                Some(&only),
                Some(&runs[0].name),
                false,
                &quiet,
            )
            .unwrap();
            assert_eq!(failed, 0, "{said}");
            assert_eq!(
                read_on_phone(&serial, "/sdcard/E2E/Docs/history.txt"),
                "first\n"
            );
        }

        /// A backup protected with scope "all" keeps its files and data sealed, skips unchanged
        /// files, passes Verify without the key, restores an older sealed version to the phone,
        /// and comes back plain when the password goes.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_password_protected_backup_stays_sealed() {
            let serial = serial();
            let tmp = tempfile::tempdir().unwrap();
            let dest = tmp.path();
            let pick = Pick {
                apps: false,
                folders: ["E2E".to_string()].into(),
                ..Pick::default()
            };
            let put = |text: &str| {
                shell(
                    &serial,
                    &format!(
                        "mkdir -p /sdcard/E2E/Docs; echo {text} > /sdcard/E2E/Docs/secret.txt"
                    ),
                );
                std::thread::sleep(Duration::from_secs(3));
            };
            put("first");
            let one = adb_backup(&phone(), "E2E", dest, pick.clone(), &quiet).unwrap();
            let root = one.root;
            set_password(&root, "e2e password", Scope::All).unwrap();
            protect(&root, &quiet).unwrap();
            let sealed = root.join("files/E2E/Docs/secret.txt.pbenc");
            assert!(sealed.exists() && !root.join("files/E2E/Docs/secret.txt").exists());

            put("second");
            let two = adb_backup(&phone(), "E2E", dest, pick.clone(), &quiet).unwrap();
            // Only the changed file was copied again, though every file is sealed.
            assert_eq!(two.copied, 1, "{:?}", two.errors);
            assert_eq!(*read_text(&sealed).unwrap(), "second\n");
            if root.join("data").is_dir() {
                let data = crate::disk::walk(&root.join("data"), |_| false);
                assert!(
                    data.files.iter().all(|f| is_sealed(&f.path)),
                    "{:?}",
                    data.files
                );
            }
            forget(&root);
            assert!(verify(&root, &quiet).is_ok());
            unlock(&root, "e2e password").unwrap();

            let runs = runs(&root);
            let first = runs.first().unwrap().name.clone();
            shell(&serial, "rm /sdcard/E2E/Docs/secret.txt");
            let only: HashSet<PathBuf> = backup_files(&root, Some(&first))
                .unwrap()
                .into_iter()
                .map(|f| f.0)
                .filter(|f| f.to_string_lossy().contains("secret.txt"))
                .collect();
            let files_only = Pick {
                apps: false,
                ..Pick::default()
            };
            let (said, failed) = restore_version(
                &phone(),
                "E2E",
                &root,
                files_only,
                Some(&only),
                Some(&first),
                false,
                &quiet,
            )
            .unwrap();
            assert_eq!(failed, 0, "{said}");
            assert_eq!(
                read_on_phone(&serial, "/sdcard/E2E/Docs/secret.txt"),
                "first\n"
            );

            unprotect(&root, &quiet).unwrap();
            assert_eq!(
                fs::read_to_string(root.join("files/E2E/Docs/secret.txt")).unwrap(),
                "second\n"
            );
            assert!(verify(&root, &quiet).is_ok());
        }

        /// Stop during the contacts, calls and messages step ends the backup and leaves the last
        /// full copy of that data as it was.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn stop_in_the_data_step_keeps_the_old_data() {
            let serial = serial();
            let tmp = tempfile::tempdir().unwrap();
            let dest = tmp.path();
            let pick = Pick {
                files: false,
                apps: false,
                data: true,
                ..Pick::default()
            };
            let first = adb_backup(&phone(), "E2E", dest, pick.clone(), &quiet).unwrap();
            let sms = first.root.join("data").join("sms.txt");
            let before = fs::read_to_string(&sms).unwrap();
            assert!(!before.is_empty());
            // The helper read the contacts and is gone again.
            assert!(first.root.join("data").join("contacts.json").exists());
            assert!(first.root.join("data").join("calendar.json").exists());
            assert_eq!(
                shell(&serial, "pm list packages org.phonebackup.companion"),
                ""
            );
            let cancel = Cancel::new();
            let _job = cancel.enter();
            let stop_when_saving = |m: Msg| {
                if matches!(&m, Msg::Step { line, .. } if line.starts_with("Saving contacts")) {
                    cancel.stop();
                }
            };
            let r = adb_backup(&phone(), "E2E", dest, pick, &stop_when_saving);
            assert_eq!(r.err(), Some(JobError::Stopped.to_string()));
            assert_eq!(fs::read_to_string(&sms).unwrap(), before);
        }

        /// A top folder of the phone's storage for one test: made empty at the start, and
        /// removed when the test ends, passed or failed, so the other tests never see it.
        struct Scratch(String);

        impl Scratch {
            fn new(name: &str) -> Scratch {
                let path = format!("/sdcard/{name}");
                shell(
                    &serial(),
                    &format!("rm -rf {p}; mkdir -p {p}", p = sh_quote(&path)),
                );
                Scratch(path)
            }

            /// Writes `body` and a line end to the file `name` inside the folder.
            fn put(&self, name: &str, body: &str) {
                let path = format!("{}/{name}", self.0);
                let dir = path.rsplit_once('/').unwrap().0;
                shell(
                    &serial(),
                    &format!(
                        "mkdir -p {} && echo {} > {}",
                        sh_quote(dir),
                        sh_quote(body),
                        sh_quote(&path)
                    ),
                );
            }
        }

        impl Drop for Scratch {
            fn drop(&mut self) {
                shell(&serial(), &format!("rm -rf {}", sh_quote(&self.0)));
            }
        }

        /// Only the files of the phone's top folder `top`.
        fn only(top: &str) -> Pick {
            Pick {
                apps: false,
                data: false,
                folders: [top.to_string()].into(),
                ..Pick::default()
            }
        }

        /// Checklist step 224: a folder of 2,000 files is listed whole on every Android version,
        /// including Android 6 whose `xargs` drops a batch boundary entry.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_folder_of_two_thousand_files_is_listed_whole() {
            let dir = Scratch::new("E2E-listing");
            let tmp = tempfile::tempdir().unwrap();
            let names: Vec<String> = (0..2000)
                .map(|i| format!("IMG_20261219_{i:04}_long_enough_name.jpg"))
                .collect();
            let paths: Vec<String> = names.iter().map(|n| format!("{}/{n}", dir.0)).collect();
            let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
            for batch in crate::phone::batches("touch", &refs, crate::phone::LINE) {
                shell_each(&serial(), "touch", batch);
            }

            let list = listing(&phone(), &dir.0, &|_| {}).expect("the listing finished");

            assert!(list.complete, "{:?}", list);
            assert_eq!(list.rows.len(), 2000);
            assert!(list.broken_names.is_empty());

            let s = adb_backup(&phone(), "E2E", tmp.path(), only("E2E-listing"), &quiet).unwrap();
            assert!(s.errors.is_empty(), "{:?}", s.errors);
            assert_eq!(s.copied, 2000);
            let saved: BTreeSet<String> = fs::read_dir(s.root.join("files").join("E2E-listing"))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            let want: BTreeSet<String> = names.into_iter().collect();
            assert_eq!(saved, want);
        }

        /// Every file and folder under `dir`, at any depth.
        fn everything_in(dir: &Path) -> Vec<PathBuf> {
            let mut out = Vec::new();
            let mut todo = vec![dir.to_path_buf()];
            while let Some(dir) = todo.pop() {
                for entry in fs::read_dir(&dir).unwrap().flatten() {
                    if entry.file_type().unwrap().is_dir() {
                        todo.push(entry.path());
                    }
                    out.push(entry.path());
                }
            }
            out
        }

        /// The one backup folder in `dest`.
        fn only_folder(dest: &Path) -> PathBuf {
            let folders: Vec<PathBuf> = fs::read_dir(dest)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            assert_eq!(folders.len(), 1, "{folders:?}");
            folders[0].clone()
        }

        /// Checklist step 5.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_finished_backup_leaves_no_part_files() {
            let tmp = tempfile::tempdir().unwrap();

            let done = adb_backup(&phone(), "E2E", tmp.path(), only("E2E"), &quiet).unwrap();

            assert!(
                done.errors.is_empty() && done.copied > 0,
                "{:?}",
                done.errors
            );
            let left: Vec<PathBuf> = everything_in(tmp.path())
                .into_iter()
                .filter(|p| {
                    let name = p.file_name().unwrap().to_string_lossy();
                    name.contains(".part") || name.contains(".pulling")
                })
                .collect();
            assert!(left.is_empty(), "{left:?}");
        }

        /// Checklist step 6. Needs the same emulator on USB (PB_E2E_SERIAL) and on TCP
        /// (`adb connect 127.0.0.1:5555`), which is how a phone on Wi-Fi is reached.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn usb_and_wifi_backups_go_into_one_folder() {
            let dir = Scratch::new("E2E-both");
            dir.put("a.txt", "a");
            let tmp = tempfile::tempdir().unwrap();

            let usb = adb_backup(&phone(), "E2E", tmp.path(), only("E2E-both"), &quiet).unwrap();
            let wifi = adb_backup(
                &AdbDevice::new("127.0.0.1:5555"),
                "E2E",
                tmp.path(),
                only("E2E-both"),
                &quiet,
            )
            .unwrap();

            assert_eq!(wifi.root, usb.root);
            assert_eq!(only_folder(tmp.path()), usb.root);
            let id = fs::read_to_string(usb.root.join(PHONE_ID)).unwrap();
            assert!(
                id.lines().count() == 1
                    && !id.trim().is_empty()
                    && id.trim().chars().all(|c| c.is_ascii_alphanumeric()),
                "{id:?}"
            );
        }

        /// Checklist step 7: Android 11 and later keep `Android/data` and `Android/obb` shut to
        /// the shell. A backup of the `Android` folder still counts as whole and saves what the
        /// phone lets it read.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn folders_android_keeps_shut_leave_a_backup_whole() {
            let dir = Scratch::new("Android/media/E2E-step7");
            dir.put("a.txt", "a");
            let tmp = tempfile::tempdir().unwrap();

            let done = adb_backup(&phone(), "E2E", tmp.path(), only("Android"), &quiet).unwrap();

            assert!(done.errors.is_empty(), "{:?}", done.errors);
            assert!(done.problems.is_empty(), "{:?}", done.problems);
            let saved = done.root.join("files/Android/media/E2E-step7/a.txt");
            assert_eq!(fs::read_to_string(saved).unwrap(), "a\n");
        }

        /// Checklist step 19.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_name_with_a_line_break_is_named_and_the_rest_saved() {
            let dir = Scratch::new("E2E-break");
            dir.put("ok.txt", "ok");
            shell(
                &serial(),
                "f=$(printf '/sdcard/E2E-break/two\\nlines.txt'); echo x > \"$f\"",
            );
            // What the phone lists, shown when the test fails.
            println!(
                "{:?}",
                shell(&serial(), &listing_command("/sdcard/E2E-break"))
            );
            let tmp = tempfile::tempdir().unwrap();

            let done = adb_backup(&phone(), "E2E", tmp.path(), only("E2E-break"), &quiet).unwrap();

            assert!(done.errors.is_empty(), "{:?}", done.errors);
            assert_eq!(done.problems.len(), 1, "{:?}", done.problems);
            assert!(
                done.problems[0].contains(
                    "E2E-break/two⏎lines.txt was not backed up because its name has a line break"
                ),
                "{:?}",
                done.problems
            );
            let folder = done.root.join("files/E2E-break");
            assert_eq!(fs::read_to_string(folder.join("ok.txt")).unwrap(), "ok\n");
            assert_eq!(everything_in(&folder), [folder.join("ok.txt")]);
        }

        /// Checklist step 69: photos sent from WhatsApp and photos in the phone's trash are saved;
        /// thumbnails and caches are not.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn sent_and_trashed_photos_are_kept_and_caches_left_out() {
            let dir = Scratch::new("E2E-keep");
            let sent = "WhatsApp/Media/WhatsApp Images/Sent/IMG-s.jpg";
            let trashed = ".trashed-1700000000-IMG.jpg";
            for name in [sent, trashed, ".thumbnails/t.jpg", ".cache/c.bin"] {
                dir.put(name, "x");
            }
            let tmp = tempfile::tempdir().unwrap();

            let done = adb_backup(&phone(), "E2E", tmp.path(), only("E2E-keep"), &quiet).unwrap();

            assert!(done.errors.is_empty(), "{:?}", done.errors);
            let folder = done.root.join("files/E2E-keep");
            assert!(folder.join(sent).exists() && folder.join(trashed).exists());
            assert!(!folder.join(".thumbnails").exists() && !folder.join(".cache").exists());
        }

        /// Checklist step 96: Stop leaves a checksum for every file it copied.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn stop_keeps_the_checksums_of_what_was_copied() {
            let tmp = tempfile::tempdir().unwrap();
            let r = {
                let cancel = Cancel::new();
                let _job = cancel.enter();
                let seen = std::cell::Cell::new(0);
                let stop_after_first_folder = |m: Msg| {
                    if matches!(m, Msg::Progress { .. }) {
                        seen.set(seen.get() + 1);
                        if seen.get() == 2 {
                            cancel.stop();
                        }
                    }
                };
                adb_backup(
                    &phone(),
                    "E2E",
                    tmp.path(),
                    only("E2E"),
                    &stop_after_first_folder,
                )
            };
            assert_eq!(r.err(), Some(JobError::Stopped.to_string()));
            let root = only_folder(tmp.path());
            let held = everything_in(&root.join("files"))
                .iter()
                .filter(|p| p.is_file())
                .count();
            assert!(held > 0);

            let msg = verify(&root, &quiet).unwrap();

            assert!(msg.starts_with("All "), "{msg}");
        }

        /// Checklist step 97.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_usb_backup_saves_the_phones_id_once() {
            let serial = serial();
            let dir = Scratch::new("E2E-id");
            dir.put("a.txt", "a");
            shell(&serial, &format!("rm -f /sdcard/{}", tag::ON_PHONE));
            let tmp = tempfile::tempdir().unwrap();

            let first = adb_backup(&phone(), "E2E", tmp.path(), only("E2E-id"), &quiet).unwrap();
            let again = adb_backup(&phone(), "E2E", tmp.path(), only("E2E-id"), &quiet).unwrap();

            assert!(
                first.notes.iter().any(|n| n == tag::SAVED_ON_PHONE),
                "{:?}",
                first.notes
            );
            let on_phone = shell(&serial, tag::READ);
            assert!(on_phone.contains("__pb_tag=1"), "{on_phone}");
            assert!(first.root.join(PHONE_TAG).exists());
            assert_eq!(again.root, first.root);
            assert!(
                !again
                    .notes
                    .iter()
                    .any(|n| n == tag::SAVED_ON_PHONE || n == tag::NOT_ON_PHONE),
                "{:?}",
                again.notes
            );
        }

        /// Checklist step 99: after a factory reset the phone has lost its ID file; restoring
        /// its backup puts it back, so its backups go on in the same folder.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_restore_puts_the_id_back_and_backups_go_on_in_its_folder() {
            let serial = serial();
            let dir = Scratch::new("E2E-reset");
            dir.put("a.txt", "a");
            let tmp = tempfile::tempdir().unwrap();
            let first = adb_backup(&phone(), "E2E", tmp.path(), only("E2E-reset"), &quiet).unwrap();
            let id = shell(&serial, tag::READ);
            assert!(id.contains("__pb_tag=1"), "{id}");
            shell(
                &serial,
                &format!("rm -f /sdcard/{} /sdcard/E2E-reset/a.txt", tag::ON_PHONE),
            );
            let files_only = Pick {
                apps: false,
                ..Pick::default()
            };

            let (said, failed) = restore_version(
                &phone(),
                "E2E",
                &first.root,
                files_only,
                None,
                None,
                false,
                &quiet,
            )
            .unwrap();
            let again = adb_backup(&phone(), "E2E", tmp.path(), only("E2E-reset"), &quiet).unwrap();

            assert_eq!(failed, 0, "{said}");
            assert!(said.contains(tag::ID_PUT_BACK), "{said}");
            assert_eq!(shell(&serial, tag::READ), id);
            assert_eq!(again.root, first.root);
        }

        /// Checklist step 67: a file changed in place, with the same size and time, is copied
        /// only when Check file contents is on. On a phone that cannot make checksums, only
        /// size and date are compared and the backup says so.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn check_file_contents_finds_a_file_changed_in_place() {
            let serial = serial();
            let dir = Scratch::new("E2E-contents");
            dir.put("a.txt", "c2");
            dir.put("b.txt", "same");
            // The phone settles a new file's time a moment after writing it, as in
            // history_keeps_every_version.
            std::thread::sleep(Duration::from_secs(3));
            let stamp = "stat -c '%s %Y' /sdcard/E2E-contents/a.txt";
            let before = shell(&serial, stamp);
            let tmp = tempfile::tempdir().unwrap();
            let pick = only("E2E-contents");
            let first = adb_backup(&phone(), "E2E", tmp.path(), pick.clone(), &quiet).unwrap();
            shell(
                &serial,
                "cd /sdcard/E2E-contents && touch -r a.txt ref && echo X2 > a.txt && sleep 3 && touch -r ref a.txt && rm ref",
            );
            assert_eq!(
                shell(&serial, stamp),
                before,
                "the phone did not keep the size and time"
            );

            let off = adb_backup(&phone(), "E2E", tmp.path(), pick.clone(), &quiet).unwrap();
            // Read this run's report before the next backup overwrites it.
            let off_copied = copied_under(&off.root, "E2E-contents");
            let can_hash = phone().can_hash();
            let on = Pick {
                check_contents: true,
                ..pick
            };
            let on = adb_backup(&phone(), "E2E", tmp.path(), on, &quiet).unwrap();
            let on_copied = copied_under(&on.root, "E2E-contents");

            assert_eq!(off_copied, Vec::<String>::new());
            if !can_hash {
                assert_eq!(on_copied, Vec::<String>::new());
                let note = "This phone cannot make checksums, so file contents were not checked: files were compared by size and date only.";
                assert!(on.notes.iter().any(|n| n == note), "{:?}", on.notes);
                return;
            }
            assert_eq!(on_copied, ["files/E2E-contents/a.txt"]);
            let path = "files/E2E-contents/a.txt";
            assert_eq!(fs::read_to_string(first.root.join(path)).unwrap(), "X2\n");
            let runs = runs(&first.root);
            let old = file_as_of(&first.root, Some(&runs[0].name), path)
                .unwrap()
                .unwrap();
            assert_eq!(fs::read_to_string(old).unwrap(), "c2\n");
        }

        /// Checklist step 94: a text that arrives while the backup saves messages is not saved
        /// half, and the next backup has it. `adb emu` sends the text, so on a real phone it
        /// checks nothing.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_text_arriving_during_the_backup_is_saved_next_time() {
            let serial = serial();
            // A real phone cannot be sent a text from here.
            if !serial.starts_with("emulator-") {
                return;
            }
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let text = format!("E2E during {secs}");
            let tmp = tempfile::tempdir().unwrap();
            let pick = Pick {
                files: false,
                apps: false,
                data: true,
                ..Pick::default()
            };
            let sent = std::cell::Cell::new(false);
            let send_while_saving = |m: Msg| {
                if !sent.get()
                    && matches!(&m, Msg::Step { line, .. } if line.starts_with("Saving contacts"))
                {
                    sent.set(true);
                    let _ = adb()
                        .args(["-s", &serial, "emu", "sms", "send", "5550123", &text])
                        .output();
                }
            };

            let first = adb_backup(
                &phone(),
                "E2E",
                tmp.path(),
                pick.clone(),
                &send_while_saving,
            )
            .unwrap();
            let query = format!(
                "content query --uri content://sms --projection _id --where \"body='{text}'\""
            );
            for _ in 0..30 {
                if shell(&serial, &query).contains("Row:") {
                    break;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            let next = adb_backup(&phone(), "E2E", tmp.path(), pick, &quiet).unwrap();

            assert!(sent.get());
            let report = fs::read_to_string(first.root.join(REPORT)).unwrap();
            assert!(
                !report
                    .lines()
                    .any(|l| l.contains("Messages:") && l.contains("basic details")),
                "{report}"
            );
            let sms = fs::read_to_string(next.root.join("data").join("sms.txt")).unwrap();
            assert!(sms.contains(&text), "{sms}");
        }
    }
}
