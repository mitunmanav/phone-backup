//! Renaming, deleting and merging saved backups.

use crate::backup::{
    CARD_NAMES, CARD_NAMES_JOURNAL, CHECKSUMS, DAMAGED_SUMS, Folded, FoldedMap, PHONE_ID,
    PHONE_TAG, RENAMED, RENAMED_JOURNAL, REPORT, RESTORE_REPORT, load_names_counted, load_renamed,
    load_sum_file, load_sums, rel, save_names, sha256, sums_lost, unhashed, update_sums_with,
};
use crate::disk::{BackupRel, BackupRoot, Found, fold_case, safe_name, walk};
use crate::job::{JobError, Msg, stopped};
use crate::library::history::{HISTORY, run_records, try_runs};
use crate::library::{is_ours, saved};
use crate::password::{LOCK, LOCK_COPY, SIGNED_LISTS, Scope, finished_lock_of, locked};
use crate::store::{
    StoredFile, copy_hashed, is_scratch_folder, own_listed_sum, plain_path, plain_size,
    same_contents, seal_in, stored,
};
use crate::words::{count, files, were};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Why a folder that looks like a backup but holds none of this app's files is not changed.
const NOT_OURS: &str = "This folder has none of Phone Backup's own files, so it was left alone.";

/// Gives a backup folder a new name in the same place. Returns its new path.
pub fn rename_backup(path: &Path, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Type a name.".into());
    }
    if safe_name(name) != name {
        return Err(crate::by_system!(
            r#"Windows does not allow that name. Leave out \ / : * ? " < > | and do not end it with a dot."#,
            r#"That name cannot be used: a backup's name must also work on Windows. Leave out \ / : * ? " < > | and do not end it with a dot."#
        )
        .into());
    }
    if saved(path).is_none() || !is_ours(path) {
        return Err(NOT_OURS.into());
    }
    if path.file_name().is_some_and(|n| n == name) {
        return Ok(path.to_path_buf());
    }
    let new = path.with_file_name(name);
    // On Windows a name that differs only in capitals finds the backup itself.
    let itself = same_folder(&new, path);
    if new.exists() && !itself {
        return Err("A folder with that name is already there.".into());
    }
    // Never while another run uses the backup: it would go on writing under the old name.
    let mut only_run = crate::disk::lock_backup(path)?;
    // A folder rename is all or nothing. On Linux a FAT or exFAT drive takes a name in other
    // capitals for the folder itself and leaves the rename undone: it goes by another name.
    #[cfg(target_os = "linux")]
    let renamed = match itself {
        true => rename_in_two(path, &new, &mut only_run),
        false => crate::disk::rename_patiently(path, &new),
    };
    #[cfg(not(target_os = "linux"))]
    let renamed = crate::disk::rename_patiently(path, &new);
    renamed.map_err(|e| {
        format!(
            concat!(
                crate::system_name!(),
                " could not rename it: {}. Close any window showing files from it and try again."
            ),
            e
        )
    })?;
    only_run.moved_to(&new);
    Ok(new)
}

/// True when `a` and `b` are known to be one folder. Two that cannot be looked at are not. On
/// Linux a FAT or exFAT drive finds a folder by its name in any capitals, but names it as asked:
/// there the folder itself tells.
fn same_folder(a: &Path, b: &Path) -> bool {
    #[cfg(target_os = "linux")]
    if matches!((crate::disk::file_id(a), crate::disk::file_id(b)), (Ok(a), Ok(b)) if a == b) {
        return true;
    }
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// Renames the folder `path` to `new`, its own name in other capitals, through a name of its
/// own beside it, which a crash in between leaves as a backup anyone can see and rename.
#[cfg(target_os = "linux")]
fn rename_in_two(
    path: &Path,
    new: &Path,
    only_run: &mut crate::disk::BackupLock,
) -> io::Result<()> {
    let mut between = path.as_os_str().to_os_string();
    between.push(" (renaming)");
    let between = PathBuf::from(between);
    if fs::symlink_metadata(&between).is_ok() {
        return Err(io::Error::other(format!(
            "{} is in the way",
            between.display()
        )));
    }
    crate::disk::rename_patiently(path, &between)?;
    match crate::disk::rename_patiently(&between, new) {
        Ok(()) => Ok(()),
        Err(e) => match crate::disk::rename_patiently(&between, path) {
            Ok(()) => Err(e),
            Err(back) => {
                only_run.moved_to(&between);
                Err(io::Error::other(format!(
                    "{e}; putting it back failed too ({back}), so the backup is still at {}",
                    between.display()
                )))
            }
        },
    }
}

/// Refuses anything but a backup of this app, and forgets its unlocked key, before deleting it.
fn check_deletable(path: &Path) -> Result<(), String> {
    // Never anything but a backup, whatever the caller passes.
    if saved(path).is_none() {
        return Err("This folder is not a phone backup, so it was left alone.".into());
    }
    if !is_ours(path) {
        return Err(NOT_OURS.into());
    }
    // A key unlocked for it would otherwise stay in memory until the app closes.
    crate::password::forget(path);
    Ok(())
}

/// Moves a backup folder to the Recycle Bin. When the folder is too big for the bin, or its
/// drive has none, Windows asks before deleting it for good. On Linux it goes to the Trash, and
/// stays where it is when it cannot.
pub fn delete_backup(path: &Path) -> Result<String, String> {
    check_deletable(path)?;
    #[cfg(target_os = "linux")]
    let trashed = crate::disk::move_to_trash(path)?;
    #[cfg(not(target_os = "linux"))]
    crate::disk::recycle(path)?;
    if path.exists() {
        return Err(format!(
            "Part of {} could not be deleted. Close any window showing files from it and try again.",
            path.display()
        ));
    }
    let said = format!(
        concat!("Moved {} to ", crate::the_trash!(), "."),
        path.display()
    );
    #[cfg(target_os = "linux")]
    let said = trashed_words(said, &trashed);
    Ok(said)
}

/// `said`, and for a backup in its drive's own Trash, when that drive's room comes back: a USB
/// drive's Trash is a hidden folder on it, which the drive keeps until the Trash is emptied.
#[cfg(target_os = "linux")]
fn trashed_words(said: String, trashed: &crate::disk::Trashed) -> String {
    match trashed.on_its_drive {
        true => {
            said + " It is in the Trash of the drive it was on: the room it takes there comes back only once the Trash is emptied."
        }
        false => said,
    }
}

/// True when `said`, why a backup was not deleted, is only that its drive has no Trash. On Linux
/// the user is then asked before it is deleted for good, as Windows asks when its Recycle Bin
/// cannot take a folder.
pub fn has_no_trash(said: &str) -> bool {
    #[cfg(target_os = "linux")]
    return said.starts_with(crate::disk::NO_TRASH);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = said;
        false
    }
}

/// Deletes a backup folder for good, once the user said so because its drive has no Trash.
/// Never anything but a backup of this app, as for [`delete_backup`].
pub fn delete_for_good(path: &Path) -> Result<String, String> {
    check_deletable(path)?;
    fs::remove_dir_all(path).map_err(|e| {
        format!(
            "Could not delete all of {}: {e}. What is left of it is still there.",
            path.display()
        )
    })?;
    Ok(format!("Deleted {} for good.", path.display()))
}

/// Files at the top of a backup that describe that backup alone, so they are never merged.
const OWN_FILES: [&str; 13] = [
    REPORT,
    RESTORE_REPORT,
    RENAMED,
    CARD_NAMES,
    CHECKSUMS,
    DAMAGED_SUMS,
    RENAMED_JOURNAL,
    CARD_NAMES_JOURNAL,
    LOCK,
    LOCK_COPY,
    SIGNED_LISTS,
    PHONE_ID,
    PHONE_TAG,
];

/// One of the two backups being merged, with the sums it lists.
struct Side<'a> {
    root: &'a Path,
    sums: BTreeMap<BackupRel, String>,
}

impl Side<'_> {
    /// The listed SHA-256 of the file stored at `at`.
    fn sum(&self, at: &Path) -> Option<&String> {
        self.sums.get(rel(self.root, at).as_str())
    }
}

/// How a file to merge compares with the one already at its name in the target.
#[derive(Debug, PartialEq)]
enum Same {
    Yes,
    No,
    /// Both backups list the same sum, but the target's file no longer matches it.
    TargetDamaged,
}

/// Whether `src` in `from` and `there` in `into` hold the same file. Sizes are compared
/// first, then the sums both backups already list, and the bytes are read only when that
/// cannot tell. When the sums agree, the target's file is read once to check it still matches
/// its own: a copy that rotted on disk must not stand in for the good one being merged.
fn same_content(from: &Side, src: &Path, into: &Side, there: &Path) -> Same {
    let size = |p: &Path| fs::metadata(p).ok().and_then(|m| plain_size(p, m.len()));
    match (size(src), size(there)) {
        (Some(a), Some(b)) if a != b => return Same::No,
        _ => {}
    }
    let (a, b) = (from.sum(src), into.sum(there));
    if let (Some(a), Some(b)) = (a, b)
        && a == b
    {
        // Only the target is read: if it matches its sum it is right, whatever `src` holds.
        return match sha256(there) {
            Ok(now) if now == *b => Same::Yes,
            _ => Same::TargetDamaged,
        };
    }
    // Sums of the files' own bytes that differ tell them apart without reading them.
    let own = |p, sum: Option<&String>| own_listed_sum(p, sum.map(String::as_str)).is_some();
    if own(src, a) && own(there, b) {
        return Same::No;
    }
    match same_contents(&StoredFile::at(src), &StoredFile::at(there)) {
        true => Same::Yes,
        false => Same::No,
    }
}

/// `apps/<package>` for a path inside the backup that is in an app's folder.
fn app_folder(rel: &str) -> Option<&str> {
    let rest = rel.strip_prefix("apps/")?;
    let (package, _) = rest.split_once('/')?;
    Some(&rel[..5 + package.len()])
}

/// The paths, each without its first `skip` bytes and without `.pbenc`.
fn plain_rels<'a>(rels: impl Iterator<Item = &'a str>, skip: usize) -> BTreeSet<String> {
    rels.map(|r| {
        let r = r.get(skip..).unwrap_or(r);
        plain_path(Path::new(r))
            .to_string_lossy()
            .replace('\\', "/")
    })
    .collect()
}

/// The apps of `from` that `into` also has, with different files. An app's files restore
/// together, so mixing two versions in one folder would break its restore: `into` keeps its own.
fn differing_apps(from: &Side, todo: &[Found], into: &Side) -> BTreeSet<String> {
    let mut by_app: BTreeMap<&str, Vec<&Found>> = BTreeMap::new();
    for f in todo {
        if let Some(app) = app_folder(&f.rel) {
            by_app.entry(app).or_default().push(f);
        }
    }
    let mut differ = BTreeSet::new();
    for (app, theirs) in by_app {
        // A folder name no backup can hold is not compared: it counts as differing, so nothing
        // of it is written over.
        let Some(app_rel) = BackupRel::new(app) else {
            differ.insert(app.to_string());
            continue;
        };
        let ours = walk(&into.root.at(&app_rel), |_| false).files;
        if ours.is_empty() {
            continue;
        }
        let same_names = plain_rels(theirs.iter().map(|f| f.rel.as_str()), app.len() + 1)
            == plain_rels(ours.iter().map(|f| f.rel.as_str()), 0);
        let same = same_names
            && theirs.iter().all(|f| {
                let plain = plain_path(Path::new(&f.rel));
                let Some(rel) = BackupRel::new(&plain.to_string_lossy().replace('\\', "/")) else {
                    return false;
                };
                let target = into.root.at(&rel);
                stored(&target)
                    .is_some_and(|there| same_content(from, &f.path, into, &there) == Same::Yes)
            });
        if !same {
            differ.insert(app.to_string());
        }
    }
    differ
}

/// The phone path a backup path would go back to, or None for a file a files restore does not
/// handle: its entry in `renamed.txt`, or its own name under `files` or `sdcard_*`.
fn phone_path(rel: &str, names: &BTreeMap<BackupRel, String>) -> Option<String> {
    if let Some(remote) = names.get(rel) {
        return Some(remote.clone());
    }
    super::default_phone_path(rel)
}

/// The owner of the file at `path` in `names` (or `names_fold`, by folded path): its exact
/// entry, then its entry in another letter case. With `default`, a file with no entry belongs
/// to the phone path `path` means by itself (or its own path for a card).
fn owner_lookup(
    is_card: bool,
    path: &str,
    folded: &str,
    default: bool,
    names: &BTreeMap<BackupRel, String>,
    names_fold: &HashMap<String, String>,
) -> Option<String> {
    names
        .get(path)
        .cloned()
        .or_else(|| names_fold.get(folded).cloned())
        .or_else(|| {
            if !default {
                return None;
            }
            if is_card {
                Some(path.to_string())
            } else {
                super::default_phone_path(path)
            }
        })
}

/// The path in `into` that means `phone` by itself, when no other name claims that path:
/// `files/…`, `sdcard_…/…`, or for a card the path itself.
fn plain_holder(
    into: &Path,
    phone: &str,
    into_exact: &HashSet<String>,
    names: &BTreeMap<BackupRel, String>,
    folded: &HashMap<String, String>,
) -> Option<PathBuf> {
    let rel = if let Some(rest) = phone.strip_prefix("/sdcard/") {
        format!("files/{rest}")
    } else if let Some(rest) = phone.strip_prefix("/storage/") {
        let (card, inner) = rest.split_once('/')?;
        format!("sdcard_{card}/{inner}")
    } else if phone.starts_with("storage_") {
        phone.to_string()
    } else {
        return None;
    };
    let rel = BackupRel::new(&rel)?;
    if !into_exact.contains(rel.as_str()) {
        return None;
    }
    let key = fold_case(rel.as_str());
    let owned = names
        .get(rel.as_str())
        .or_else(|| folded.get(&key))
        .is_some_and(|owner| owner != phone);
    if owned {
        return None;
    }
    stored(&into.at(&rel))
}

/// Copies every file of backup `from` into backup `into`. A file already there with the same
/// bytes is skipped; one with different bytes is never replaced: the copy gets " (2)", " (3)"...
/// An app whose files differ keeps `into`'s copy, as two versions of one app cannot restore
/// together. The reports are left out (each backup keeps its own), and so are older versions:
/// they describe `from` and would not match `into`'s files. Returns what it did, in plain words.
pub fn merge_backups(from: &Path, into: &Path, report: &dyn Fn(Msg)) -> Result<String, String> {
    if saved(from).is_none() || saved(into).is_none() {
        return Err("Both folders must be phone backups.".into());
    }
    // The same folder can be named in two ways (capitals, a link, `..`), so compare where they are.
    let (a, b) = (fs::canonicalize(from), fs::canonicalize(into));
    let (a, b) = match (&a, &b) {
        (Ok(a), Ok(b)) => (a.as_path(), b.as_path()),
        _ => (from, into),
    };
    if a == b {
        return Err("Choose two different backups.".into());
    }
    if a.starts_with(b) || b.starts_with(a) {
        return Err("One backup is inside the other. Choose two backups side by side.".into());
    }
    let ours = |b: &Path| saved(b).is_some() && is_ours(b);
    if let Some(b) = [from, into].into_iter().find(|b| !ours(b)) {
        return Err(format!(
            "{} has none of Phone Backup's own files, so nothing was merged.",
            b.display()
        ));
    }
    for b in [from, into] {
        if locked(b) {
            report(Msg::Locked(b.to_path_buf()));
            return Err(JobError::Locked.into());
        }
    }
    // Protected files must stay protected: the target's password has to cover them too. A
    // backup half way through a password change holds some files in each form.
    let scope = |b: &Path| finished_lock_of(b).map(|l| l.map(|l| l.scope));
    let (from_scope, into_scope) = (scope(from)?, scope(into)?);
    let covered = matches!(
        (from_scope, into_scope),
        (None, _) | (_, Some(Scope::All)) | (Some(Scope::Data), Some(Scope::Data))
    );
    if !covered {
        return Err("The backup you copy from has a password. Give the other backup a password that protects as much first, so the copied files stay protected.".into());
    }
    let found = walk(from, |rel| rel == HISTORY || is_scratch_folder(rel));
    if let Some((dir, e)) = found.errors.first() {
        return Err(format!("Cannot open {}: {e}", dir.display()));
    }
    let todo: Vec<Found> = found
        .files
        .into_iter()
        .filter(|f| !OWN_FILES.contains(&f.rel.as_str()))
        .collect();
    let into_found = walk(into, |rel| rel == HISTORY || is_scratch_folder(rel));
    if let Some((dir, e)) = into_found.errors.first() {
        return Err(format!("Cannot open {}: {e}", dir.display()));
    }
    let (mut into_exact, mut into_folded) = (HashSet::new(), HashMap::new());
    for f in into_found.files {
        let plain = plain_path(Path::new(&f.rel))
            .to_string_lossy()
            .replace('\\', "/");
        into_folded.insert(fold_case(&plain), plain.clone());
        into_exact.insert(plain);
    }
    // Lists that cannot be read stop the merge before anything is copied: taken for empty
    // ones, the target's would be written over and lose what they held.
    let read = |e: io::Error| format!("Cannot read {e}");
    let into_file = load_sum_file(into).map_err(read)?;
    let damaged = into_file.damage_note();
    let (from_side, into_side) = (
        Side {
            root: from,
            sums: load_sums(from).map_err(read)?,
        },
        Side {
            root: into,
            sums: into_file.sums,
        },
    );
    let (from_names, mut map) = (
        load_renamed(from).map_err(read)?,
        load_renamed(into).map_err(read)?,
    );
    let cards = |b: &Path| load_names_counted(b, CARD_NAMES).map(|(m, _)| m);
    let (from_cards, mut card_map) = (cards(from).map_err(read)?, cards(into).map_err(read)?);
    let from_names_map = FoldedMap::folders_only(from, &from_names);
    let from_cards_map = FoldedMap::folders_only(from, &from_cards);
    let by_fold = |m: &BTreeMap<BackupRel, String>| -> HashMap<String, String> {
        m.iter()
            .map(|(local, remote)| (fold_case(local.as_str()), remote.clone()))
            .collect()
    };
    let (mut renamed_fold, mut cards_fold) = (by_fold(&map), by_fold(&card_map));
    // What older versions of the target hold at each path, read once, with their real spellings.
    let mut older: HashMap<String, Vec<String>> = HashMap::new();
    for r in try_runs(into)?.iter().flat_map(|run| &run.replaced) {
        let plain = plain_path(Path::new(r.path.as_str()))
            .to_string_lossy()
            .replace('\\', "/");
        let entries = older.entry(fold_case(&plain)).or_default();
        if !entries.contains(&plain) {
            entries.push(plain);
        }
    }
    let any_case = crate::disk::ignores_case(into);
    let no_names: BTreeMap<BackupRel, String> = BTreeMap::new();
    let kept_apps = differing_apps(&from_side, &todo, &into_side);
    let (mut copied, mut same, mut renamed_n, mut data_renamed) = (0, 0, 0, 0);
    let mut damaged_targets = 0;
    // Where the target holds a phone file under another path than the one it means by itself.
    let mut held: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for (local, remote) in map.iter().chain(&card_map) {
        held.entry(remote.clone()).or_default().push(into.at(local));
    }
    let mut targets = Vec::new();
    // The sum of each copy, made while it was written, so no copy is read again for it.
    let mut made = HashMap::new();
    // Copied files get sums, and their real phone names, whichever way the merge ends: an entry
    // only where the path does not mean the phone path by itself and the target holds none of
    // that phone file yet; with one, the copy restores as named, " (2)".
    let end = |targets: &[PathBuf],
               made: HashMap<PathBuf, String>,
               names: &BTreeMap<BackupRel, String>,
               cards: &BTreeMap<BackupRel, String>| {
        let names =
            save_names(into, RENAMED, names).and_then(|()| save_names(into, CARD_NAMES, cards));
        (names, update_sums_with(into, &[], targets, made, report))
    };
    let save_notes = |names: io::Result<()>, sums: io::Result<usize>| {
        let mut note = String::new();
        if let Err(e) = names {
            note += &format!(
                concat!(
                    " The list of renamed files could not be saved ({}), so a restore may use ",
                    crate::by_system!("the Windows names", "the names the backup gave the files"),
                    "."
                ),
                e
            );
        }
        match sums {
            Ok(0) => {}
            Ok(n) => note += &format!(" {}", unhashed(n)),
            Err(e) => note += &format!(" {}", sums_lost(&e)),
        }
        note
    };
    for (n, f) in todo.iter().enumerate() {
        if stopped() {
            let saved = end(&targets, made, &map, &card_map);
            return Err(format!(
                "You stopped copying. {} copied so far stay in the backup.{}",
                files(copied + renamed_n),
                save_notes(saved.0, saved.1)
            ));
        }
        // Sealed files are copied by their own name, sealed again or not as `into` needs.
        let plain_rel = plain_path(Path::new(&f.rel))
            .to_string_lossy()
            .replace('\\', "/");
        report(Msg::Progress {
            done: n,
            total: todo.len(),
            now: plain_rel.clone(),
        });
        if app_folder(&plain_rel).is_some_and(|app| kept_apps.contains(app)) {
            continue;
        }
        let Some(rel) = BackupRel::new(&plain_rel) else {
            let saved = end(&targets, made, &map, &card_map);
            return Err(format!(
                "{plain_rel} has a name a backup cannot hold, so the copying stopped there. {} copied so far stay in the backup.{}",
                files(copied + renamed_n),
                save_notes(saved.0, saved.1)
            ));
        };
        let is_card = plain_rel.starts_with("storage_");
        let source_s = if is_card {
            match from_cards_map.get_file(from, &rel) {
                Folded::Found(remote) => Some(remote.clone()),
                Folded::Ambiguous => {
                    let saved = end(&targets, made, &map, &card_map);
                    return Err(format!(
                        "{} is listed under more than one name in the list of SD card names, so the copying stopped there. {} copied so far stay in the backup.{}",
                        plain_rel,
                        files(copied + renamed_n),
                        save_notes(saved.0, saved.1)
                    ));
                }
                Folded::Missing => Some(plain_rel.clone()),
            }
        } else {
            match from_names_map.get_file(from, &rel) {
                Folded::Found(remote) => Some(remote.clone()),
                Folded::Ambiguous => {
                    let saved = end(&targets, made, &map, &card_map);
                    return Err(format!(
                        "{} is listed under more than one name in the list of renamed files, so the copying stopped there. {} copied so far stay in the backup.{}",
                        plain_rel,
                        files(copied + renamed_n),
                        save_notes(saved.0, saved.1)
                    ));
                }
                Folded::Missing => super::default_phone_path(&plain_rel),
            }
        };
        let first = into.at(&rel);
        let mut target = first.clone();
        let mut k = 1;
        let mut met_same = false;
        let elsewhere = source_s.as_ref().and_then(|s| held.get(s));
        let implied = source_s.as_deref().and_then(|s| {
            let (names, folded) = if is_card {
                (&card_map, &cards_fold)
            } else {
                (&map, &renamed_fold)
            };
            plain_holder(into, s, &into_exact, names, folded)
        });
        let mut there = elsewhere
            .into_iter()
            .flatten()
            .filter_map(|p| stored(p))
            .chain(implied);
        if there.any(|there| {
            met_same = true;
            same_content(&from_side, &f.path, &into_side, &there) == Same::Yes
        }) {
            same += 1;
            continue;
        }
        let mut numbered_stem: Option<(String, Option<String>)> = None;
        let free = loop {
            let here = crate::backup::rel(into, &target);
            let there = stored(&target);
            if source_s.is_none() {
                match there {
                    Some(there) => match same_content(&from_side, &f.path, &into_side, &there) {
                        Same::Yes => break false,
                        Same::TargetDamaged => damaged_targets += 1,
                        Same::No => {}
                    },
                    None => break true,
                }
            } else {
                match there {
                    Some(there) => {
                        let actual_here: &str = if into_exact.contains(&here) {
                            &here
                        } else {
                            into_folded
                                .get(&fold_case(&here))
                                .map_or(&here, String::as_str)
                        };
                        let folded = fold_case(actual_here);
                        let (names, names_fold) = if is_card {
                            (&card_map, &cards_fold)
                        } else {
                            (&map, &renamed_fold)
                        };
                        let owner =
                            owner_lookup(is_card, actual_here, &folded, true, names, names_fold);
                        if owner.as_ref() == source_s.as_ref() {
                            match same_content(&from_side, &f.path, &into_side, &there) {
                                Same::Yes => break false,
                                Same::TargetDamaged => {
                                    damaged_targets += 1;
                                    met_same = true;
                                }
                                Same::No => met_same = true,
                            }
                        } else if met_same && k > 1 {
                            // A numbered copy an earlier merge made of this file goes back as
                            // named; the same bytes there are already saved.
                            let self_owner = if is_card {
                                Some(actual_here.to_string())
                            } else {
                                phone_path(actual_here, &no_names)
                            };
                            if owner == self_owner
                                && same_content(&from_side, &f.path, &into_side, &there)
                                    == Same::Yes
                            {
                                break false;
                            }
                        }
                    }
                    None => {
                        let folded = fold_case(&here);
                        let blocked = older.get(&folded).is_some_and(|entries| {
                            entries.iter().any(|old_rel| {
                                if !any_case && old_rel != &here {
                                    return false;
                                }
                                let old_fold = fold_case(old_rel);
                                let (names, names_fold) = if is_card {
                                    (&card_map, &cards_fold)
                                } else {
                                    (&map, &renamed_fold)
                                };
                                let old_owner = owner_lookup(
                                    is_card, old_rel, &old_fold, true, names, names_fold,
                                );
                                met_same || old_owner.as_ref() != source_s.as_ref()
                            })
                        });
                        let (names, names_fold) = if is_card {
                            (&card_map, &cards_fold)
                        } else {
                            (&map, &renamed_fold)
                        };
                        let owner = owner_lookup(is_card, &here, &folded, false, names, names_fold);
                        if !blocked
                            && (owner.is_none() || owner.as_ref() == source_s.as_ref() && !met_same)
                        {
                            break true;
                        }
                    }
                }
            }
            k += 1;
            let (stem, ext) = numbered_stem.get_or_insert_with(|| {
                (
                    first
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    first.extension().map(|e| e.to_string_lossy().into_owned()),
                )
            });
            target = first.with_file_name(match ext {
                Some(ext) => format!("{stem} ({k}).{ext}"),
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
            let saved = end(&targets, made, &map, &card_map);
            let note = save_notes(saved.0, saved.1);
            let note = if note.is_empty() {
                note
            } else {
                format!(".{note}")
            };
            return Err(format!("Cannot write in {}: {e}{note}", dir.display()));
        }
        // Written under a staging name and renamed whole: a failed copy leaves nothing.
        let copy =
            seal_in(into, &target).and_then(|seal| copy_hashed(&f.path, &target, seal.as_ref()));
        let (real_at, here) = match copy {
            Ok(c) => {
                // The name it is saved under on disk, which may differ in letter case from the
                // one asked for on Windows.
                let real_at = match (fs::canonicalize(&c.at), fs::canonicalize(into)) {
                    (Ok(at), Ok(root)) => {
                        BackupRel::new(&crate::backup::rel(&root, &at)).map(|rel| into.at(&rel))
                    }
                    _ => None,
                }
                .unwrap_or_else(|| c.at.clone());
                let here = crate::backup::rel(into, &plain_path(&real_at));
                made.insert(real_at.clone(), c.sum);
                targets.push(real_at.clone());
                into_folded.insert(fold_case(&here), here.clone());
                into_exact.insert(here.clone());
                (real_at, here)
            }
            Err(e) => {
                let saved = end(&targets, made, &map, &card_map);
                let note = save_notes(saved.0, saved.1);
                let note = if note.is_empty() {
                    note
                } else {
                    format!(".{note}")
                };
                return Err(format!("Could not copy {}: {e}{note}", f.path.display()));
            }
        };
        if let Some(source) = &source_s {
            let means = if is_card {
                here == *source
            } else {
                phone_path(&here, &no_names).as_ref() == Some(source)
            };
            if !means
                && !met_same
                && let Some(key) = BackupRel::new(&here)
            {
                // The path is this file's for the rest of the merge too.
                let (names, folded) = if is_card {
                    (&mut card_map, &mut cards_fold)
                } else {
                    (&mut map, &mut renamed_fold)
                };
                held.entry(source.clone()).or_default().push(real_at);
                folded.insert(fold_case(&here), source.clone());
                names.insert(key, source.clone());
            }
        }
        if k == 1 {
            copied += 1;
        } else {
            renamed_n += 1;
            if plain_rel.starts_with("data/") {
                data_renamed += 1;
            }
        }
    }
    let (names, sums) = end(&targets, made, &map, &card_map);
    let mut msg = format!(
        "Copied {}. {} {} already there.",
        files(copied + renamed_n),
        files(same),
        were(same)
    );
    let older = run_records(from).len();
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
    if damaged_targets > 0 {
        msg += &format!(
            " {} in this backup no longer matched {}; the good {} added beside {}.",
            files(damaged_targets),
            if damaged_targets == 1 {
                "its checksum"
            } else {
                "their checksums"
            },
            if damaged_targets == 1 {
                "copy was"
            } else {
                "copies were"
            },
            if damaged_targets == 1 { "it" } else { "them" }
        );
    }
    if data_renamed > 0 {
        msg += &format!(
            " {} of contacts, calls, messages or calendar {} saved that way; Read and Restore use only the backup's own, so open {} from the data folder.",
            files(data_renamed),
            if data_renamed == 1 { "was" } else { "were" },
            if data_renamed == 1 { "it" } else { "them" }
        );
    }
    if !kept_apps.is_empty() {
        let n = kept_apps.len();
        msg += &format!(
            " {} {} different in the two backups; an app's files restore together, so this backup keeps its own copy of {}.",
            count(n),
            if n == 1 { "app is" } else { "apps are" },
            if n == 1 { "it" } else { "them" }
        );
    }
    msg += &save_notes(names, sums);
    if let Some(note) = damaged {
        msg += &format!(" {note}");
    }
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::update_sums;
    use crate::disk::folder_size;
    #[cfg(any(windows, target_os = "linux"))]
    use crate::password::lock_of;
    use crate::password::{forget, protect, set_password};
    use crate::store::{read_file, write_file};

    fn put(root: &Path, files: &[(&str, &str)]) {
        fs::create_dir_all(root).unwrap();
        if !root.join(REPORT).exists() {
            fs::write(root.join(REPORT), "").unwrap();
        }
        for (path, text) in files {
            let p = root.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
    }

    #[test]
    fn a_merge_stops_when_the_target_history_cannot_be_read() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("Old_A"), root.path().join("New_B"));
        put(&a, &[("files/a.jpg", "a")]);
        put(&b, &[("files/b.jpg", "b")]);
        fs::write(b.join(HISTORY), "not a folder").unwrap();

        let err = merge_backups(&a, &b, &|_| {}).unwrap_err();

        assert!(
            err.starts_with("The older versions of this backup could not be read"),
            "{err}"
        );
        assert!(!b.join("files/a.jpg").exists());
    }

    #[test]
    fn a_merge_leaves_each_backup_its_own_phone_id() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("Old_A"), root.path().join("New_B"));
        put(&a, &[("files/a.jpg", "a"), (PHONE_TAG, "aaaa\nOld\n")]);
        put(&b, &[("files/b.jpg", "b")]);

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert!(b.join("files/a.jpg").exists());
        assert!(!b.join(PHONE_TAG).exists());
        assert!(!b.join("phone-tag (2).txt").exists());
    }

    #[test]
    fn merges_backups_without_overwriting() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("Old_A"), root.path().join("New_B"));
        put(
            &a,
            &[
                ("files/DCIM/same.jpg", "same"),
                ("files/DCIM/clash.jpg", "from a"),
                ("files/DCIM/new.jpg", "new"),
                (REPORT, "a's report"),
                (CHECKSUMS, "a's sums"),
                (SIGNED_LISTS, "a's signatures"),
            ],
        );
        put(
            &b,
            &[
                ("files/DCIM/same.jpg", "same"),
                ("files/DCIM/clash.jpg", "from b"),
                (REPORT, "b's report"),
            ],
        );
        let msg = merge_backups(&a, &b, &|_| {}).unwrap();
        // Running it again changes nothing: every file is now already there.
        let again = merge_backups(&a, &b, &|_| {}).unwrap();
        let read = |p: &str| fs::read_to_string(b.join(p)).unwrap();
        assert_eq!(read("files/DCIM/clash.jpg"), "from b");
        assert_eq!(read("files/DCIM/clash (2).jpg"), "from a");
        assert_eq!(read("files/DCIM/new.jpg"), "new");
        assert_eq!(read(REPORT), "b's report");
        assert_eq!(
            fs::read_to_string(a.join("files/DCIM/clash.jpg")).unwrap(),
            "from a"
        );
        // A's sums are not copied as a file; B's list gains the copied files.
        assert!(!b.join("checksums (2).sha256").exists());
        assert!(!b.join(SIGNED_LISTS).exists() && !b.join("checksums (2).sig").exists());
        let sums = read(CHECKSUMS);
        assert!(
            sums.contains("new.jpg") && sums.contains("clash (2).jpg"),
            "{sums}"
        );
        assert!(
            msg.starts_with("Copied 2 files. 1 file was already there."),
            "{msg}"
        );
        assert!(again.starts_with("Copied 0 files. 3 files were"), "{again}");
        assert!(merge_backups(&a, root.path(), &|_| {}).is_err());
    }

    #[test]
    fn a_merge_keeps_a_21_2_wrong_case_renamed_entry() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("Old_A"), root.path().join("New_B"));
        put(&a, &[("files/DCIM/a_b.jpg", "renamed")]);
        put(&b, &[("files/keep.txt", "keep")]);
        if !crate::disk::ignores_case(&b) {
            return;
        }
        fs::write(
            a.join(RENAMED),
            "files/dcim/a_b.jpg\t/sdcard/DCIM/a:b.jpg\n",
        )
        .unwrap();

        merge_backups(&a, &b, &|_| {}).unwrap();

        let renamed = load_renamed(&b).unwrap();
        assert_eq!(
            renamed.get(&BackupRel::new("files/DCIM/a_b.jpg").unwrap()),
            Some(&"/sdcard/DCIM/a:b.jpg".to_string())
        );
    }

    #[test]
    fn an_early_stop_that_cannot_save_its_lists_says_so() {
        for (blocked, warning) in [
            (RENAMED, "The list of renamed files could not be saved"),
            (CHECKSUMS, "The checksum file could not be saved"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
            put(&a, &[("files/a.jpg", "one"), ("files/b.jpg", "two")]);
            put(&b, &[("files/keep.txt", "keep")]);
            let cancel = crate::job::Cancel::new();
            let _job = cancel.enter();

            let said = merge_backups(&a, &b, &|m| {
                if matches!(m, Msg::Progress { done: 0, .. }) {
                    // A folder where the list must be saved, made after it was read.
                    fs::remove_file(b.join(blocked)).ok();
                    fs::create_dir(b.join(blocked)).unwrap();
                    fs::write(b.join(blocked).join("x"), "").unwrap();
                    cancel.stop();
                }
            });

            let e = said.unwrap_err();
            assert!(e.starts_with("You stopped copying. 1 file"), "{e}");
            assert!(e.contains(warning), "{blocked}: {e}");
        }
    }

    #[test]
    fn a_stopped_merge_keeps_the_sums_of_the_files_it_copied() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/a.jpg", "one"), ("files/b.jpg", "two")]);
        put(&b, &[("files/keep.txt", "keep")]);
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();

        // Stop is pressed while the first file is copied.
        let said = merge_backups(&a, &b, &|m| {
            if matches!(m, Msg::Progress { done: 0, .. }) {
                cancel.stop();
            }
        });

        assert!(said.unwrap_err().starts_with("You stopped copying. 1 file"));
        let copied: Vec<String> = ["files/a.jpg", "files/b.jpg"]
            .into_iter()
            .filter(|p| b.join(p).exists())
            .map(String::from)
            .collect();
        let sums = load_sums(&b).unwrap();
        assert_eq!(
            sums.keys().map(|k| k.to_string()).collect::<Vec<_>>(),
            copied
        );
        assert_eq!(
            sums[copied[0].as_str()],
            sha256(&b.join(&copied[0])).unwrap()
        );
    }

    #[test]
    fn merging_keeps_hidden_files_and_skips_unfinished_copies() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/.hidden/x.jpg", "hidden"),
                ("files/.phone-backup-9-0.part", "half"),
            ],
        );
        put(&b, &[("files/keep.txt", "keep")]);

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("files/.hidden/x.jpg")).unwrap(),
            "hidden"
        );
        assert!(!b.join("files/.phone-backup-9-0.part").exists());
    }

    /// A merge that ends early (here a folder that cannot be made; Stop ends it the same way)
    /// still lists the real phone names of the files copied so far.
    #[test]
    fn a_merge_that_ends_early_keeps_the_phone_names_of_what_it_copied() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/DCIM/a_b.jpg", "renamed"),
                ("files/z/y.jpg", "blocked"),
                (RENAMED, "files/DCIM/a_b.jpg\t/sdcard/DCIM/a:b.jpg\n"),
            ],
        );
        // A file where the folder `files/z` must go.
        put(&b, &[("files/z", "a file")]);

        assert!(merge_backups(&a, &b, &|_| {}).is_err());

        assert!(b.join("files/DCIM/a_b.jpg").exists());
        assert_eq!(
            load_renamed(&b)
                .unwrap()
                .get("files/DCIM/a_b.jpg")
                .map(String::as_str),
            Some("/sdcard/DCIM/a:b.jpg")
        );
    }

    #[test]
    fn an_error_after_saving_lists_has_a_period_before_its_note() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/z/y.jpg", "blocked")]);
        put(&b, &[("files/z", "a file")]);

        let said = merge_backups(&a, &b, &|m| {
            if matches!(m, Msg::Progress { done: 0, .. }) {
                fs::create_dir(b.join(RENAMED)).unwrap();
                fs::write(b.join(RENAMED).join("x"), "").unwrap();
            }
        });

        let e = said.unwrap_err();
        assert!(e.starts_with("Cannot write in "), "{e}");
        assert!(
            e.contains("). The list of renamed files could not be saved"),
            "{e}"
        );
    }

    #[test]
    fn a_file_the_target_holds_under_another_path_is_found_by_its_phone_path() {
        for (bytes, back) in [
            ("photo", &["/sdcard/a:b.jpg"][..]),
            // Another photo: as named, beside the target's own.
            ("other", &["/sdcard/a:b.jpg", "/sdcard/a_b.jpg"][..]),
        ] {
            let root = tempfile::tempdir().unwrap();
            let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
            put(
                &a,
                &[
                    ("files/a_b.jpg", bytes),
                    (RENAMED, "files/a_b.jpg\t/sdcard/a:b.jpg\n"),
                ],
            );
            put(
                &b,
                &[
                    ("files/a_b (2).jpg", "photo"),
                    (RENAMED, "files/a_b (2).jpg\t/sdcard/a:b.jpg\n"),
                ],
            );

            merge_backups(&a, &b, &|_| {}).unwrap();

            let listing = crate::restore::backup_listing(&b, None).unwrap();
            assert_eq!(listing.remotes, back, "{bytes}");
        }
    }

    #[test]
    fn a_file_the_target_holds_at_its_plain_phone_path_is_found() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/old.jpg", "photo"),
                (RENAMED, "files/old.jpg\t/sdcard/DCIM/photo.jpg\n"),
            ],
        );
        put(&b, &[("files/DCIM/photo.jpg", "photo")]);

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert!(!b.join("files/old.jpg").exists());
        let listing = crate::restore::backup_listing(&b, None).unwrap();
        assert_eq!(listing.remotes, ["/sdcard/DCIM/photo.jpg"]);
    }

    #[test]
    fn a_plain_phone_path_with_another_owner_is_not_the_same_file() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/old.jpg", "photo"),
                (RENAMED, "files/old.jpg\t/sdcard/DCIM/photo.jpg\n"),
            ],
        );
        put(
            &b,
            &[
                ("files/DCIM/photo.jpg", "photo"),
                (RENAMED, "files/DCIM/photo.jpg\t/sdcard/DCIM/other.jpg\n"),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert!(b.join("files/old.jpg").exists());
    }

    #[test]
    fn a_plain_phone_path_with_another_owner_in_other_letter_case_is_not_the_same_file() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/old.jpg", "photo"),
                (RENAMED, "files/old.jpg\t/sdcard/DCIM/photo.jpg\n"),
            ],
        );
        put(
            &b,
            &[
                ("files/DCIM/photo.jpg", "photo"),
                (RENAMED, "files/dcim/photo.jpg\t/sdcard/DCIM/other.jpg\n"),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert!(b.join("files/old.jpg").exists());
    }

    #[test]
    fn a_stale_owner_in_another_letter_case_keeps_the_plain_path_free() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/DCIM/a_b.jpg", "from a")]);
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                (RENAMED, "files/DCIM/A_B.JPG\t/sdcard/DCIM/other.jpg\n"),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("files/DCIM/a_b (2).jpg")).unwrap(),
            "from a"
        );
        assert!(!b.join("files/DCIM/a_b.jpg").exists());
    }

    #[test]
    fn a_stale_card_owner_in_another_letter_case_keeps_the_plain_path_free() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/keep.txt", "a keep"),
                ("storage_SD/DCIM/a_b.jpg", "from a"),
            ],
        );
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                (
                    CARD_NAMES,
                    "storage_SD/DCIM/A_B.JPG\tstorage_SD/DCIM/other.jpg\n",
                ),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("storage_SD/DCIM/a_b (2).jpg")).unwrap(),
            "from a"
        );
        assert!(!b.join("storage_SD/DCIM/a_b.jpg").exists());
    }

    #[test]
    fn a_card_file_the_target_holds_at_its_plain_path_is_found() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/keep.txt", "keep"),
                ("storage_SD/old.jpg", "photo"),
                (
                    CARD_NAMES,
                    "storage_SD/old.jpg\tstorage_SD/Pictures/card.jpg\n",
                ),
            ],
        );
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                ("storage_SD/Pictures/card.jpg", "photo"),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert!(!b.join("storage_SD/old.jpg").exists());
    }

    #[test]
    fn a_renamed_file_meets_a_plain_phone_file_in_another_letter_case_as_a_different_file() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/old.jpg", "photo"),
                (RENAMED, "files/old.jpg\t/sdcard/Photo.jpg\n"),
            ],
        );
        put(&b, &[("files/photo.jpg", "photo")]);

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("files/old.jpg")).unwrap(),
            "photo"
        );
        assert_eq!(
            load_renamed(&b).unwrap()["files/old.jpg"].as_str(),
            "/sdcard/Photo.jpg"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_plain_phone_file_in_another_letter_case_is_saved_beside_the_targets() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/Photo.jpg", "photo")]);
        put(&b, &[("files/photo.jpg", "photo")]);

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("files/Photo (2).jpg")).unwrap(),
            "photo"
        );
        assert_eq!(
            fs::read_to_string(b.join("files/photo.jpg")).unwrap(),
            "photo"
        );
        assert_eq!(
            load_renamed(&b).unwrap()["files/Photo (2).jpg"].as_str(),
            "/sdcard/Photo.jpg"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_copied_file_is_recorded_under_the_letter_case_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/dcim/a.jpg", "photo")]);
        put(&b, &[("files/DCIM/b.jpg", "other")]);

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            load_renamed(&b).unwrap()["files/DCIM/a.jpg"].as_str(),
            "/sdcard/dcim/a.jpg"
        );
        assert!(
            load_sums(&b)
                .unwrap()
                .contains_key(&BackupRel::new("files/DCIM/a.jpg").unwrap())
        );
        let msg = merge_backups(&a, &b, &|_| {}).unwrap();
        assert!(
            msg.starts_with("Copied 0 files. 1 file was already there."),
            "{msg}"
        );
    }

    #[test]
    fn a_renamed_file_meets_the_targets_plain_phone_file_in_the_same_letter_case() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/old.jpg", "photo"),
                (RENAMED, "files/old.jpg\t/sdcard/Photo.jpg\n"),
            ],
        );
        put(&b, &[("files/Photo.jpg", "photo")]);

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert!(!b.join("files/old.jpg").exists());
        assert!(load_renamed(&b).unwrap().is_empty());
        let listing = crate::restore::backup_listing(&b, None).unwrap();
        assert_eq!(listing.remotes, ["/sdcard/Photo.jpg"]);
    }

    #[test]
    fn a_merge_keeps_two_phone_files_whose_paths_differ_in_letter_case() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/a.jpg", "same"),
                ("files/b.jpg", "same"),
                (
                    RENAMED,
                    "files/a.jpg\t/sdcard/Pic.jpg\nfiles/b.jpg\t/sdcard/pic.jpg\n",
                ),
            ],
        );
        put(&b, &[("files/keep.txt", "keep")]);

        merge_backups(&a, &b, &|_| {}).unwrap();

        let names = load_renamed(&b).unwrap();
        assert_eq!(names["files/a.jpg"].as_str(), "/sdcard/Pic.jpg");
        assert_eq!(names["files/b.jpg"].as_str(), "/sdcard/pic.jpg");
        assert_eq!(fs::read_to_string(b.join("files/a.jpg")).unwrap(), "same");
        assert_eq!(fs::read_to_string(b.join("files/b.jpg")).unwrap(), "same");
    }

    #[test]
    fn a_renamed_card_file_meets_a_plain_card_file_in_another_letter_case_as_a_different_file() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/keep.txt", "keep"),
                ("storage_SD/old.jpg", "photo"),
                (CARD_NAMES, "storage_SD/old.jpg\tstorage_SD/Photo.jpg\n"),
            ],
        );
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                ("storage_SD/photo.jpg", "photo"),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("storage_SD/old.jpg")).unwrap(),
            "photo"
        );
        assert_eq!(
            load_names_counted(&b, CARD_NAMES).unwrap().0["storage_SD/old.jpg"].as_str(),
            "storage_SD/Photo.jpg"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_plain_card_file_in_another_letter_case_is_saved_beside_the_targets() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/keep.txt", "keep"),
                ("storage_SD/Photo.jpg", "photo"),
            ],
        );
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                ("storage_SD/photo.jpg", "photo"),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("storage_SD/Photo (2).jpg")).unwrap(),
            "photo"
        );
        assert_eq!(
            fs::read_to_string(b.join("storage_SD/photo.jpg")).unwrap(),
            "photo"
        );
        assert_eq!(
            load_names_counted(&b, CARD_NAMES).unwrap().0["storage_SD/Photo (2).jpg"].as_str(),
            "storage_SD/Photo.jpg"
        );
    }

    #[cfg(windows)]
    #[test]
    fn an_older_version_in_another_letter_case_does_not_claim_a_new_file() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/Photo.jpg", "new")]);
        put(
            &b,
            &[("files/keep.txt", "keep"), ("files/photo.jpg", "older")],
        );
        let rec = crate::library::Recorder::named(&b, "r1", 1);
        for path in ["files/keep.txt", "files/photo.jpg"] {
            let at = b.join(path);
            rec.added(&at, fs::metadata(&at).unwrap().len());
        }
        rec.finish();
        let rec = crate::library::Recorder::named(&b, "r2", 2);
        rec.move_old(&b.join("files/photo.jpg")).unwrap();
        rec.finish();

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("files/Photo (2).jpg")).unwrap(),
            "new"
        );
        assert_eq!(
            load_renamed(&b).unwrap()["files/Photo (2).jpg"].as_str(),
            "/sdcard/Photo.jpg"
        );
    }

    #[cfg(windows)]
    #[test]
    fn an_older_card_version_in_another_letter_case_does_not_claim_a_new_card_file() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[("files/keep.txt", "keep"), ("storage_SD/Photo.jpg", "new")],
        );
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                ("storage_SD/photo.jpg", "older"),
            ],
        );
        let rec = crate::library::Recorder::named(&b, "r1", 1);
        for path in ["files/keep.txt", "storage_SD/photo.jpg"] {
            let at = b.join(path);
            rec.added(&at, fs::metadata(&at).unwrap().len());
        }
        rec.finish();
        let rec = crate::library::Recorder::named(&b, "r2", 2);
        rec.move_old(&b.join("storage_SD/photo.jpg")).unwrap();
        rec.finish();

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("storage_SD/Photo (2).jpg")).unwrap(),
            "new"
        );
        assert_eq!(
            load_names_counted(&b, CARD_NAMES).unwrap().0["storage_SD/Photo (2).jpg"].as_str(),
            "storage_SD/Photo.jpg"
        );
    }

    /// The first file takes the numbered path the second has in its own backup.
    #[test]
    fn a_path_filled_by_this_merge_belongs_to_the_file_it_got() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/a_b (2)", "same bytes"),
                ("files/a_b", "same bytes"),
                (RENAMED, "files/a_b\t/sdcard/a:b\n"),
            ],
        );
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                (RENAMED, "files/a_b\t/sdcard/a?b\n"),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        let back: BTreeSet<String> = crate::restore::backup_listing(&b, None)
            .unwrap()
            .remotes
            .into_iter()
            .collect();
        assert_eq!(
            back,
            ["/sdcard/a:b", "/sdcard/a_b (2)", "/sdcard/keep.txt"]
                .map(String::from)
                .into()
        );
    }

    #[test]
    fn a_merge_carries_the_sd_card_names_of_the_files_it_copied() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/a.txt", "phone file"),
                ("storage_SD/_CON.txt", "card file"),
                (CARD_NAMES, "storage_SD/_CON.txt\tstorage_SD/CON.txt\n"),
            ],
        );
        put(
            &b,
            &[
                ("files/b.txt", "phone file"),
                ("storage_SD/_AUX.txt", "its own"),
                (CARD_NAMES, "storage_SD/_AUX.txt\tstorage_SD/AUX.txt\n"),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join(CARD_NAMES)).unwrap(),
            "storage_SD/_AUX.txt\tstorage_SD/AUX.txt\nstorage_SD/_CON.txt\tstorage_SD/CON.txt\n"
        );
        // The list describes its own backup, so it is never copied over as a file.
        assert!(!b.join("card-names (2).txt").exists());
    }

    #[test]
    fn a_copied_file_never_takes_a_path_listed_for_another_phone_file() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/DCIM/a_b.jpg", "from a")]);
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                (RENAMED, "files/DCIM/a_b.jpg\t/sdcard/DCIM/a:b.jpg\n"),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert!(!b.join("files/DCIM/a_b.jpg").exists());
        assert_eq!(
            fs::read_to_string(b.join("files/DCIM/a_b (2).jpg")).unwrap(),
            "from a"
        );
        let names = load_renamed(&b).unwrap();
        assert_eq!(names["files/DCIM/a_b.jpg"].as_str(), "/sdcard/DCIM/a:b.jpg");
        assert_eq!(
            names["files/DCIM/a_b (2).jpg"].as_str(),
            "/sdcard/DCIM/a_b.jpg"
        );
    }

    #[test]
    fn a_copied_file_uses_a_path_whose_stale_entry_names_the_same_phone_file() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/DCIM/a_b.jpg", "same phone file"),
                (RENAMED, "files/DCIM/a_b.jpg\t/sdcard/DCIM/a:b.jpg\n"),
            ],
        );
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                (RENAMED, "files/DCIM/a_b.jpg\t/sdcard/DCIM/a:b.jpg\n"),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("files/DCIM/a_b.jpg")).unwrap(),
            "same phone file"
        );
        assert!(!b.join("files/DCIM/a_b (2).jpg").exists());
        assert_eq!(
            load_renamed(&b).unwrap()["files/DCIM/a_b.jpg"].as_str(),
            "/sdcard/DCIM/a:b.jpg"
        );
    }

    #[test]
    fn a_copied_file_skips_a_numbered_path_listed_for_another_phone_file() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/DCIM/a_b.jpg", "from a")]);
        put(
            &b,
            &[
                ("files/DCIM/a_b.jpg", "from b"),
                (RENAMED, "files/DCIM/a_b (2).jpg\t/sdcard/DCIM/other.jpg\n"),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("files/DCIM/a_b.jpg")).unwrap(),
            "from b"
        );
        assert!(!b.join("files/DCIM/a_b (2).jpg").exists());
        assert_eq!(
            fs::read_to_string(b.join("files/DCIM/a_b (3).jpg")).unwrap(),
            "from a"
        );
        let names = load_renamed(&b).unwrap();
        assert_eq!(
            names["files/DCIM/a_b (2).jpg"].as_str(),
            "/sdcard/DCIM/other.jpg"
        );
        assert!(!names.contains_key("files/DCIM/a_b (3).jpg"));
    }

    #[test]
    fn a_copied_card_file_never_takes_a_path_listed_for_another_card_file() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/a.txt", "phone file"),
                ("storage_SD/Docs/_CON.txt", "from a"),
                (
                    CARD_NAMES,
                    "storage_SD/Docs/_CON.txt\tstorage_SD/Docs/two.txt\n",
                ),
            ],
        );
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                (
                    CARD_NAMES,
                    "storage_SD/Docs/_CON.txt\tstorage_SD/Docs/one.txt\n",
                ),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert!(!b.join("storage_SD/Docs/_CON.txt").exists());
        assert_eq!(
            fs::read_to_string(b.join("storage_SD/Docs/_CON (2).txt")).unwrap(),
            "from a"
        );
        let cards = load_names_counted(&b, CARD_NAMES).unwrap().0;
        assert_eq!(
            cards["storage_SD/Docs/_CON.txt"].as_str(),
            "storage_SD/Docs/one.txt"
        );
        assert_eq!(
            cards["storage_SD/Docs/_CON (2).txt"].as_str(),
            "storage_SD/Docs/two.txt"
        );
    }

    #[test]
    fn a_copied_card_file_meeting_its_own_card_path_restores_as_named() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/keep.txt", "keep"),
                ("storage_SD/Docs/a.txt", "from a"),
                (
                    CARD_NAMES,
                    "storage_SD/Docs/a.txt\tstorage_SD/Docs/from_a.txt\n",
                ),
            ],
        );
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                ("storage_SD/Docs/a.txt", "from b"),
                (
                    CARD_NAMES,
                    "storage_SD/Docs/a.txt\tstorage_SD/Docs/from_a.txt\nstorage_SD/Docs/a (2).txt\tstorage_SD/Docs/other.txt\n",
                ),
            ],
        );

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("storage_SD/Docs/a.txt")).unwrap(),
            "from b"
        );
        assert_eq!(
            fs::read_to_string(b.join("storage_SD/Docs/a (3).txt")).unwrap(),
            "from a"
        );
        let cards = load_names_counted(&b, CARD_NAMES).unwrap().0;
        assert!(!cards.contains_key("storage_SD/Docs/a (3).txt"));
    }

    #[test]
    fn a_merge_saves_the_rename_list_and_clears_its_leftover_journal() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/new.txt", "new")]);
        put(&b, &[("files/keep.txt", "keep")]);
        fs::write(
            b.join(RENAMED_JOURNAL),
            "+files/Docs/C_x.txt\t/sdcard/Docs/C:.txt\n",
        )
        .unwrap();

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert!(!b.join(RENAMED_JOURNAL).exists());
        assert_eq!(
            load_renamed(&b).unwrap()["files/Docs/C_x.txt"].as_str(),
            "/sdcard/Docs/C:.txt"
        );
    }

    #[test]
    fn a_copied_file_of_a_protected_backup_keeps_a_path_for_another_phone_file_free() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/DCIM/a_b.jpg", "from a")]);
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                (RENAMED, "files/DCIM/a_b.jpg\t/sdcard/DCIM/a:b.jpg\n"),
            ],
        );
        for side in [&a, &b] {
            set_password(side, "pw", Scope::All).unwrap();
            protect(side, &|_| {}).unwrap();
        }

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert!(b.join("files/DCIM/a_b (2).jpg.pbenc").exists());
        assert_eq!(
            load_renamed(&b).unwrap()["files/DCIM/a_b (2).jpg"].as_str(),
            "/sdcard/DCIM/a_b.jpg"
        );
        forget(&a);
        forget(&b);
    }

    fn restored_rows(root: &Path, version: Option<&str>) -> Vec<(String, String)> {
        let listing = crate::restore::backup_listing(root, version).unwrap();
        let mut rows: Vec<(String, String)> = listing
            .files
            .into_iter()
            .map(|(path, ..)| rel(root, &path))
            .zip(listing.remotes)
            .collect();
        rows.sort();
        rows
    }

    fn name_map(pairs: &[(&str, &str)]) -> BTreeMap<BackupRel, String> {
        pairs
            .iter()
            .map(|(local, remote)| (BackupRel::new(local).unwrap(), (*remote).to_string()))
            .collect()
    }

    fn rows(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut rows: Vec<(String, String)> = pairs
            .iter()
            .map(|(local, remote)| ((*local).to_string(), (*remote).to_string()))
            .collect();
        rows.sort();
        rows
    }

    #[test]
    fn merging_uses_the_owner_of_a_path_for_the_latest_and_older_restores() {
        struct Case {
            name: &'static str,
            from_files: &'static [(&'static str, &'static str)],
            from_names: &'static [(&'static str, &'static str)],
            from_cards: &'static [(&'static str, &'static str)],
            into_files: &'static [(&'static str, &'static str)],
            into_names: &'static [(&'static str, &'static str)],
            into_cards: &'static [(&'static str, &'static str)],
            history_only: Option<(&'static str, &'static str)>,
            want_names: &'static [(&'static str, &'static str)],
            want_cards: &'static [(&'static str, &'static str)],
            latest: &'static [(&'static str, &'static str)],
            older: &'static [(&'static str, &'static str)],
        }
        let cases = [
            Case {
                name: "equal bytes of another phone file are not the same file",
                from_files: &[("files/DCIM/a_b.jpg", "same")],
                from_names: &[("files/DCIM/a_b.jpg", "/sdcard/DCIM/a:b.jpg")],
                from_cards: &[],
                into_files: &[("files/DCIM/a_b.jpg", "same")],
                into_names: &[("files/DCIM/a_b.jpg", "/sdcard/DCIM/other.jpg")],
                into_cards: &[],
                history_only: None,
                want_names: &[
                    ("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg"),
                    ("files/DCIM/a_b.jpg", "/sdcard/DCIM/other.jpg"),
                ],
                want_cards: &[],
                latest: &[
                    ("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg"),
                    ("files/DCIM/a_b.jpg", "/sdcard/DCIM/other.jpg"),
                ],
                older: &[
                    ("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg"),
                    ("files/DCIM/a_b.jpg", "/sdcard/DCIM/other.jpg"),
                ],
            },
            Case {
                name: "a numbered copy keeps its real phone name",
                from_files: &[("files/DCIM/a_b.jpg", "new")],
                from_names: &[("files/DCIM/a_b.jpg", "/sdcard/DCIM/a:b.jpg")],
                from_cards: &[],
                into_files: &[("files/DCIM/a_b.jpg", "old")],
                into_names: &[],
                into_cards: &[],
                history_only: None,
                want_names: &[("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg")],
                want_cards: &[],
                latest: &[
                    ("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg"),
                    ("files/DCIM/a_b.jpg", "/sdcard/DCIM/a_b.jpg"),
                ],
                older: &[
                    ("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg"),
                    ("files/DCIM/a_b.jpg", "/sdcard/DCIM/a_b.jpg"),
                ],
            },
            Case {
                name: "a copy with another of the phone file already there takes no old entry",
                from_files: &[("files/DCIM/a_b.jpg", "new")],
                from_names: &[("files/DCIM/a_b.jpg", "/sdcard/DCIM/a:b.jpg")],
                from_cards: &[],
                into_files: &[("files/DCIM/a_b.jpg", "old")],
                into_names: &[
                    ("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg"),
                    ("files/DCIM/a_b.jpg", "/sdcard/DCIM/a:b.jpg"),
                ],
                into_cards: &[],
                history_only: None,
                want_names: &[
                    ("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg"),
                    ("files/DCIM/a_b.jpg", "/sdcard/DCIM/a:b.jpg"),
                ],
                want_cards: &[],
                latest: &[
                    ("files/DCIM/a_b (3).jpg", "/sdcard/DCIM/a_b (3).jpg"),
                    ("files/DCIM/a_b.jpg", "/sdcard/DCIM/a:b.jpg"),
                ],
                older: &[
                    ("files/DCIM/a_b (3).jpg", "/sdcard/DCIM/a_b (3).jpg"),
                    ("files/DCIM/a_b.jpg", "/sdcard/DCIM/a:b.jpg"),
                ],
            },
            Case {
                name: "an entry is not added where only an older version holds a file",
                from_files: &[("files/DCIM/a_b.jpg", "new")],
                from_names: &[("files/DCIM/a_b.jpg", "/sdcard/DCIM/a:b.jpg")],
                from_cards: &[],
                into_files: &[("files/keep.txt", "keep")],
                into_names: &[],
                into_cards: &[],
                history_only: Some(("files/DCIM/a_b.jpg", "older")),
                want_names: &[("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg")],
                want_cards: &[],
                latest: &[
                    ("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg"),
                    ("files/keep.txt", "/sdcard/keep.txt"),
                ],
                older: &[
                    ("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg"),
                    ("files/keep.txt", "/sdcard/keep.txt"),
                    ("history/r2/files/DCIM/a_b.jpg", "/sdcard/DCIM/a_b.jpg"),
                ],
            },
            Case {
                name: "card names follow the same owner rule",
                from_files: &[
                    ("files/keep.txt", "keep"),
                    ("storage_SD card/Docs/_CON.txt", "from a"),
                ],
                from_names: &[],
                from_cards: &[(
                    "storage_SD card/Docs/_CON.txt",
                    "storage_SD card/Docs/two.txt",
                )],
                into_files: &[
                    ("files/keep.txt", "keep"),
                    ("storage_SD card/Docs/_CON.txt", "from b"),
                ],
                into_names: &[],
                into_cards: &[(
                    "storage_SD card/Docs/_CON.txt",
                    "storage_SD card/Docs/one.txt",
                )],
                history_only: None,
                want_names: &[],
                want_cards: &[
                    (
                        "storage_SD card/Docs/_CON (2).txt",
                        "storage_SD card/Docs/two.txt",
                    ),
                    (
                        "storage_SD card/Docs/_CON.txt",
                        "storage_SD card/Docs/one.txt",
                    ),
                ],
                latest: &[
                    ("files/keep.txt", "/sdcard/keep.txt"),
                    (
                        "storage_SD card/Docs/_CON (2).txt",
                        "/storage/SD card/Docs/two.txt",
                    ),
                    (
                        "storage_SD card/Docs/_CON.txt",
                        "/storage/SD card/Docs/one.txt",
                    ),
                ],
                older: &[
                    ("files/keep.txt", "/sdcard/keep.txt"),
                    (
                        "storage_SD card/Docs/_CON (2).txt",
                        "/storage/SD card/Docs/two.txt",
                    ),
                    (
                        "storage_SD card/Docs/_CON.txt",
                        "/storage/SD card/Docs/one.txt",
                    ),
                ],
            },
            Case {
                name: "a list entry in another letter case owns the path",
                from_files: &[("files/DCIM/a_b.jpg", "same")],
                from_names: &[("files/DCIM/a_b.jpg", "/sdcard/DCIM/a:b.jpg")],
                from_cards: &[],
                into_files: &[("files/DCIM/a_b.jpg", "same")],
                into_names: &[("files/DCIM/A_B.JPG", "/sdcard/DCIM/other.jpg")],
                into_cards: &[],
                history_only: None,
                want_names: &[
                    ("files/DCIM/A_B.JPG", "/sdcard/DCIM/other.jpg"),
                    ("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg"),
                ],
                want_cards: &[],
                latest: &[
                    ("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg"),
                    ("files/DCIM/a_b.jpg", "/sdcard/DCIM/a_b.jpg"),
                ],
                older: &[
                    ("files/DCIM/a_b (2).jpg", "/sdcard/DCIM/a:b.jpg"),
                    ("files/DCIM/a_b.jpg", "/sdcard/DCIM/a_b.jpg"),
                ],
            },
        ];
        for case in cases {
            let dir = tempfile::tempdir().unwrap();
            let (a, b) = (dir.path().join("A_1"), dir.path().join("B_2"));
            put(&a, case.from_files);
            put(&b, case.into_files);
            if let Some((path, bytes)) = case.history_only {
                let at = b.join(path);
                fs::create_dir_all(at.parent().unwrap()).unwrap();
                fs::write(&at, bytes).unwrap();
            }
            let rec = crate::library::Recorder::named(&b, "r1", 1);
            for (path, _) in case.into_files.iter().chain(case.history_only.iter()) {
                let at = b.join(path);
                rec.added(&at, fs::metadata(&at).unwrap().len());
            }
            rec.finish();
            if let Some((path, _)) = case.history_only {
                let rec = crate::library::Recorder::named(&b, "r2", 2);
                rec.move_old(&b.join(path)).unwrap();
                rec.finish();
            }
            let save = |root: &Path, list: &str, pairs: &[(&str, &str)]| {
                if !pairs.is_empty() {
                    save_names(root, list, &name_map(pairs)).unwrap();
                }
            };
            save(&a, RENAMED, case.from_names);
            save(&a, CARD_NAMES, case.from_cards);
            save(&b, RENAMED, case.into_names);
            save(&b, CARD_NAMES, case.into_cards);

            merge_backups(&a, &b, &|_| {}).unwrap();

            assert_eq!(
                load_renamed(&b).unwrap(),
                name_map(case.want_names),
                "{}: renamed",
                case.name
            );
            assert_eq!(
                load_names_counted(&b, CARD_NAMES).unwrap().0,
                name_map(case.want_cards),
                "{}: card names",
                case.name
            );
            assert_eq!(
                restored_rows(&b, None),
                rows(case.latest),
                "{}: latest",
                case.name
            );
            assert_eq!(
                restored_rows(&b, Some("r1")),
                rows(case.older),
                "{}: older",
                case.name
            );
        }
    }

    #[test]
    fn a_history_only_renamed_path_of_the_same_phone_file_is_reused() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/DCIM/a_b.jpg", "same"),
                (RENAMED, "files/DCIM/a_b.jpg\t/sdcard/DCIM/a:b.jpg\n"),
            ],
        );
        put(
            &b,
            &[("files/keep.txt", "keep"), ("files/DCIM/a_b.jpg", "older")],
        );
        let rec = crate::library::Recorder::named(&b, "r1", 1);
        for path in ["files/keep.txt", "files/DCIM/a_b.jpg"] {
            let at = b.join(path);
            rec.added(&at, fs::metadata(&at).unwrap().len());
        }
        rec.finish();
        let rec = crate::library::Recorder::named(&b, "r2", 2);
        rec.move_old(&b.join("files/DCIM/a_b.jpg")).unwrap();
        rec.finish();
        save_names(
            &b,
            RENAMED,
            &name_map(&[("files/DCIM/a_b.jpg", "/sdcard/DCIM/a:b.jpg")]),
        )
        .unwrap();

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("files/DCIM/a_b.jpg")).unwrap(),
            "same"
        );
        assert!(!b.join("files/DCIM/a_b (2).jpg").exists());
    }

    #[test]
    fn a_history_only_renamed_card_path_of_the_same_phone_file_is_reused() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("files/keep.txt", "a keep"),
                ("storage_SD/DCIM/a_b.jpg", "same"),
                (
                    CARD_NAMES,
                    "storage_SD/DCIM/a_b.jpg\tstorage_SD/DCIM/a:b.jpg\n",
                ),
            ],
        );
        put(
            &b,
            &[
                ("files/keep.txt", "keep"),
                ("storage_SD/DCIM/a_b.jpg", "older"),
            ],
        );
        let rec = crate::library::Recorder::named(&b, "r1", 1);
        for path in ["files/keep.txt", "storage_SD/DCIM/a_b.jpg"] {
            let at = b.join(path);
            rec.added(&at, fs::metadata(&at).unwrap().len());
        }
        rec.finish();
        let rec = crate::library::Recorder::named(&b, "r2", 2);
        rec.move_old(&b.join("storage_SD/DCIM/a_b.jpg")).unwrap();
        rec.finish();
        save_names(
            &b,
            CARD_NAMES,
            &name_map(&[("storage_SD/DCIM/a_b.jpg", "storage_SD/DCIM/a:b.jpg")]),
        )
        .unwrap();

        merge_backups(&a, &b, &|_| {}).unwrap();

        assert_eq!(
            fs::read_to_string(b.join("storage_SD/DCIM/a_b.jpg")).unwrap(),
            "same"
        );
        assert!(!b.join("storage_SD/DCIM/a_b (2).jpg").exists());
    }

    #[test]
    fn an_unreadable_rename_list_stops_the_merge_before_anything_is_copied() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/new.txt", "new")]);
        put(&b, &[("files/keep.txt", "keep")]);
        fs::write(b.join(RENAMED), [0xff]).unwrap();

        let e = merge_backups(&a, &b, &|_| {}).unwrap_err();

        assert!(e.starts_with("Cannot read") && e.contains(RENAMED), "{e}");
        assert_eq!(fs::read(b.join(RENAMED)).unwrap(), [0xff]);
        assert!(!b.join("files/new.txt").exists());
    }

    #[test]
    fn merging_never_touches_a_phone_file_named_like_a_side_file() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/Download/a.txt", "new")]);
        put(&b, &[("files/Download/a.txt.part", "keep")]);

        merge_backups(&a, &b, &|_| {}).unwrap();

        let read = |p: &str| fs::read_to_string(b.join(p)).unwrap();
        assert_eq!(read("files/Download/a.txt.part"), "keep");
        assert_eq!(read("files/Download/a.txt"), "new");
    }

    #[test]
    fn an_app_that_differs_keeps_the_target_version_whole() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[
                ("apps/com.x/base.apk", "x version 2"),
                ("apps/com.x/split_config.apk", "x split 2"),
                ("apps/com.y/base.apk", "y"),
            ],
        );
        put(&b, &[("apps/com.x/base.apk", "x version 1")]);

        let msg = merge_backups(&a, &b, &|_| {}).unwrap();

        let apks: Vec<_> = walk(&b.join("apps/com.x"), |_| false)
            .files
            .into_iter()
            .map(|f| f.rel)
            .collect();
        assert_eq!(apks, ["base.apk"]);
        assert_eq!(
            fs::read_to_string(b.join("apps/com.x/base.apk")).unwrap(),
            "x version 1"
        );
        assert_eq!(
            fs::read_to_string(b.join("apps/com.y/base.apk")).unwrap(),
            "y"
        );
        assert!(msg.contains("1 app is different"), "{msg}");
    }

    #[test]
    fn a_different_data_file_is_saved_aside_and_said() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(
            &a,
            &[("files/x.jpg", "x"), ("data/sms.txt", "a's messages")],
        );
        put(
            &b,
            &[("files/x.jpg", "x"), ("data/sms.txt", "b's messages")],
        );

        let msg = merge_backups(&a, &b, &|_| {}).unwrap();

        assert!(
            msg.contains("contacts, calls, messages or calendar"),
            "{msg}"
        );
        assert_eq!(
            fs::read_to_string(b.join("data/sms (2).txt")).unwrap(),
            "a's messages"
        );
    }

    #[test]
    fn matching_sums_with_a_damaged_target_are_not_the_same() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("files/x.jpg", "abc")]);
        put(&b, &[("files/x.jpg", "abc")]);
        for side in [&a, &b] {
            let all = [side.join("files/x.jpg")];
            update_sums(side, &all, &all, &|_| {}).unwrap();
        }
        let side = |root| Side {
            root,
            sums: load_sums(root).unwrap(),
        };
        let (from, into) = (side(&a), side(&b));
        let (src, there) = (a.join("files/x.jpg"), b.join("files/x.jpg"));
        assert_eq!(same_content(&from, &src, &into, &there), Same::Yes);

        // Same size, other bytes: both lists still agree, but the target no longer matches.
        fs::write(&there, "abd").unwrap();

        assert_eq!(
            same_content(&from, &src, &into, &there),
            Same::TargetDamaged
        );
    }

    #[test]
    fn copies_between_protected_backups_keep_files_protected() {
        let root = tempfile::tempdir().unwrap();
        let (a, b, plain) = (
            root.path().join("A_1"),
            root.path().join("B_2"),
            root.path().join("C_3"),
        );
        for d in [&a, &b, &plain] {
            fs::create_dir_all(d.join("files")).unwrap();
            fs::create_dir_all(d.join("data")).unwrap();
            fs::write(d.join(REPORT), "").unwrap();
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
        assert_eq!(*read_file(&b.join("data/sms (2).txt")).unwrap(), b"from a");
        assert_eq!(*read_file(&b.join("data/sms.txt")).unwrap(), b"from b");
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
            *read_file(&b.join("data/calls.txt")).unwrap(),
            b"plain calls"
        );

        // A backup whose password was not entered asks for it first.
        forget(&a);
        let asked = std::cell::Cell::new(false);
        let err = merge_backups(&a, &b, &|m| {
            asked.set(asked.get() | matches!(m, Msg::Locked(_)))
        })
        .unwrap_err();
        assert_eq!(err, JobError::Locked.to_string());
        assert!(asked.get());
        forget(&b);
    }

    #[test]
    fn a_backup_whose_password_change_is_unfinished_is_not_merged() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("A_1"), root.path().join("B_2"));
        put(&a, &[("data/sms.txt", "from a"), ("files/a.jpg", "a")]);
        put(&b, &[("data/calls.txt", "from b"), ("files/b.jpg", "b")]);
        // A password set and its files not yet sealed: Lock was stopped before it finished.
        set_password(&b, "b", Scope::Data).unwrap();

        for (from, into) in [(&a, &b), (&b, &a)] {
            let err = merge_backups(from, into, &|_| {}).unwrap_err();

            assert!(err.contains("was not finished"), "{err}");
        }
        assert!(!b.join("files/a.jpg").exists());
        assert!(!a.join("files/b.jpg").exists());
        forget(&b);
    }

    #[test]
    fn merge_refuses_one_backup_named_two_ways_or_one_inside_the_other() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("Pixel 8_A");
        let inner = a.join("old").join("Pixel 8_B");
        put(&a, &[("files/x.jpg", "x")]);
        put(&inner, &[("files/y.jpg", "y")]);
        // Windows does not tell capitals apart; elsewhere a link to the folder above does it.
        #[cfg(windows)]
        let again = root.path().join("PIXEL 8_a");
        #[cfg(unix)]
        let again = {
            let link = root.path().join("same");
            std::os::unix::fs::symlink(root.path(), &link).unwrap();
            link.join("Pixel 8_A")
        };

        let same = merge_backups(&a, &again, &|_| {});
        let nested = merge_backups(&inner, &a, &|_| {});

        assert_eq!(same.unwrap_err(), "Choose two different backups.");
        assert!(nested.unwrap_err().contains("inside the other"));
        assert!(inner.join("files/y.jpg").exists());
    }

    #[test]
    fn a_folder_that_is_no_backup_any_more_is_neither_renamed_nor_merged() {
        let dir = tempfile::tempdir().unwrap();
        let (card, other) = (dir.path().join("Pixel_A"), dir.path().join("Pixel_B"));
        // What told that it is one is gone since it was listed; a report alone tells nothing.
        put(&card, &[("storage_SD card/a.jpg", "1")]);
        put(&other, &[("files/b.jpg", "2")]);

        assert_eq!(rename_backup(&card, "New"), Err(NOT_OURS.into()));
        assert!(merge_backups(&card, &other, &|_| {}).is_err());
        assert!(merge_backups(&other, &card, &|_| {}).is_err());
        assert!(card.join("storage_SD card/a.jpg").exists());
    }

    #[test]
    fn renames_a_backup_and_refuses_bad_or_taken_names() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("Pixel 8_A"), root.path().join("Pixel 8_B"));
        put(&a, &[("files/x.jpg", "12345")]);
        put(&b, &[("files/y.jpg", "")]);

        assert!(rename_backup(&a, "Pixel 8_B").is_err());
        let refused = rename_backup(&a, "Mum: old").unwrap_err();
        assert!(refused.contains("Leave out"), "{refused}");
        // Linux allows the name itself: it is refused so the backup also opens on Windows.
        #[cfg(target_os = "linux")]
        assert!(refused.starts_with("That name cannot be used"), "{refused}");
        assert!(rename_backup(&a, "  ").is_err());
        let moved = rename_backup(&a, " Mum's old phone ").unwrap();

        assert_eq!(moved, root.path().join("Mum's old phone"));
        assert_eq!(folder_size(&moved), 5);
        assert!(!a.exists() && b.exists());
    }

    #[test]
    fn two_folders_that_cannot_be_looked_at_are_not_known_to_be_one() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("gone a"), root.path().join("gone b"));
        assert!(!same_folder(&a, &b));
        fs::create_dir(&a).unwrap();
        assert!(same_folder(&a, &a));
        assert!(!same_folder(&a, &b));
    }

    #[test]
    fn a_backup_can_be_renamed_to_its_own_name_in_other_capitals() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("pixel 8");
        put(&a, &[("files/x.jpg", "12345")]);

        assert_eq!(rename_backup(&a, "pixel 8").unwrap(), a);
        let moved = rename_backup(&a, "Pixel 8").unwrap();

        assert_eq!(moved, root.path().join("Pixel 8"));
        let names: Vec<_> = fs::read_dir(root.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["Pixel 8"]);
        assert_eq!(folder_size(&moved), 5);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_rename_in_two_steps_changes_nothing_when_the_name_between_is_taken() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("pixel 8");
        put(&a, &[("files/x.jpg", "12345")]);
        fs::create_dir(root.path().join("pixel 8 (renaming)")).unwrap();

        let mut only_run = crate::disk::lock_backup(&a).unwrap();
        assert!(rename_in_two(&a, &root.path().join("Pixel 8"), &mut only_run).is_err());
        drop(only_run);

        assert_eq!(folder_size(&a), 5);
        assert!(!root.path().join("Pixel 8").exists());
    }

    #[test]
    fn never_deletes_a_folder_that_is_not_a_backup() {
        let root = tempfile::tempdir().unwrap();
        let other = root.path().join("Notes");
        put(&other, &[("keep.txt", "keep")]);
        assert!(delete_backup(&other).is_err());
        assert!(delete_for_good(&other).is_err());
        assert!(other.join("keep.txt").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_backup_in_its_drives_own_trash_says_its_room_comes_back_once_the_trash_is_emptied() {
        let said = "Moved /media/ann/USB/Pixel 8 to the Trash.".to_string();
        let trashed = |on_its_drive| crate::disk::Trashed {
            place: PathBuf::from("/media/ann/USB/.Trash-1000/files/Pixel 8"),
            on_its_drive,
        };

        assert_eq!(trashed_words(said.clone(), &trashed(false)), said);
        assert_eq!(
            trashed_words(said.clone(), &trashed(true)),
            said + " It is in the Trash of the drive it was on: the room it takes there comes back only once the Trash is emptied."
        );
    }

    #[test]
    fn a_backup_deleted_for_good_is_gone_and_the_one_beside_it_stays() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("Pixel 8_A"), root.path().join("Pixel 8_B"));
        put(&a, &[("files/x.jpg", "x")]);
        put(&b, &[("files/y.jpg", "y")]);

        let said = delete_for_good(&a).unwrap();

        assert_eq!(said, format!("Deleted {} for good.", a.display()));
        assert!(!a.exists() && b.join("files/y.jpg").exists());
    }

    #[test]
    fn only_a_drive_with_no_trash_is_a_reason_to_delete_for_good() {
        assert!(!has_no_trash(
            "Could not move /a to the Trash: busy. Nothing was deleted."
        ));
        #[cfg(target_os = "linux")]
        assert!(has_no_trash(&format!(
            "{}, so /a could not be moved there. Nothing was deleted.",
            crate::disk::NO_TRASH
        )));
    }

    /// The Recycle Bin is Windows' own. On Linux a test here would fill the user's own Trash;
    /// the Trash is tested in `disk::trash`, with a Trash folder of the test's own.
    #[cfg(windows)]
    #[test]
    fn deletes_only_the_chosen_backup() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("Pixel 8_A"), root.path().join("Pixel 8_B"));
        put(&a, &[("files/x.jpg", "x")]);
        put(&b, &[("files/y.jpg", "y")]);

        let deleted = delete_backup(&a);

        assert!(deleted.is_ok(), "{deleted:?}");
        assert!(!a.exists() && b.exists());
    }

    /// Windows' Recycle Bin takes paths of at most 260 characters. A backup with a longer path
    /// inside goes whole or stays whole, never half moved.
    #[cfg(windows)]
    #[test]
    fn a_backup_with_a_long_path_inside_is_deleted_whole_or_left_whole() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("Pixel 8_A");
        let deep = format!("files/{}/{}/x.jpg", "d".repeat(120), "e".repeat(120));
        put(
            &a,
            &[
                ("files/a.jpg", "a"),
                (deep.as_str(), "x"),
                ("files/z.jpg", "z"),
            ],
        );
        assert!(a.join(&deep).as_os_str().len() > 260);

        let deleted = delete_backup(&a);

        match deleted {
            Ok(_) => assert!(!a.exists()),
            Err(e) => {
                assert!(a.join("files/a.jpg").exists(), "{e}");
                assert!(a.join(&deep).exists(), "{e}");
                assert!(a.join("files/z.jpg").exists(), "{e}");
            }
        }
    }

    /// On Linux the backup goes to a Trash of the test's own, never the user's.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn a_deleted_backup_does_not_keep_its_key_in_memory() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("Pixel 8_A");
        put(&a, &[("files/x.jpg", "x")]);
        set_password(&a, "a", Scope::Data).unwrap();
        let lock = lock_of(&a).unwrap().unwrap();
        assert!(crate::password::key_of(&lock).is_some());

        #[cfg(target_os = "linux")]
        crate::disk::with_home_trash(&root.path().join("Trash"), || delete_backup(&a)).unwrap();
        #[cfg(windows)]
        delete_backup(&a).unwrap();

        assert!(crate::password::key_of(&lock).is_none());
    }
}
