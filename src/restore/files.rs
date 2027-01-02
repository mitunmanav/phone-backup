//! Restoring saved files to a phone, as they are now or as of an earlier run.

use crate::backup::{
    CARD_NAMES, CHECKSUMS, Folded, FoldedMap, Job, Pick, RESTORE_REPORT, SUMS_CHANGED,
    app_folder_denied, card_names_damage_note, load_names_counted, load_renamed_counted, load_sums,
    phone_sums, rel, renamed_damage_note, report_lost, same_file, save_report, tag,
};
use crate::disk::{
    BackupRel, BackupRoot, Inside, PhonePath, fold_case, ignores_case, no_link_below,
    remove_stale_staging, stale_staging_note, walk,
};
use crate::job::{JobError, Msg, hold_phone, stopped};
use crate::library::{AsOf, HISTORY, as_of, try_changed_records};
use crate::password::{ListCheck, check_list, hex};
use crate::phone::{
    Device, Each, LINE, Outgoing, STORAGES, Sent, batches, sh_quote, storage_names,
};
use crate::restore::apps::{NO_APPS, restore_apps};
use crate::restore::personal::restore_personal;
use crate::restore::preview::{self, EXAMPLES, Part, Row};
use crate::restore::publish::{
    Copy, Temps, hash_copies, make_folders, publish, remove_folders, temp_folders,
};
use crate::restore::scratch::Scratch;
use crate::store::{
    ReadSum, StoredFile, first_locked, locate, own_listed_sum, plain_path, plain_rel,
    plain_sha256_until, plain_size, same_contents, stored,
};
use crate::words::{count, files, or_list, size, were};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Why a copy in the backup is not going to the phone.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    /// Its phone name is not safe to write to.
    Unsafe,
    /// Another copy has the same phone name apart from capital letters.
    Twin,
    /// Another copy of the same phone file goes back, such as one saved in the other mode. Said
    /// only when both were asked for by name, and never a failure: the phone has the file.
    Same,
    /// Its older copy kept in the backup's history is missing.
    MissingOld,
    /// It is sealed and its own size could not be read.
    NoSize,
}

/// A copy in the backup that will not go to the phone, and why.
struct Left {
    /// Its path in the backup, in the latest folder or in a run's history.
    local: PathBuf,
    /// The phone path it goes back to.
    remote: String,
    why: Why,
}

/// What a backup folder holds to restore, and what it holds but cannot put back.
#[derive(Default)]
struct Scan {
    /// Each file and the phone path it goes back to, in phone-path order.
    jobs: Vec<Job>,
    /// SD cards the phone lacks, each with how many files the backup holds for it.
    missing: Vec<(String, usize)>,
    /// Storages saved in File transfer mode (`storage_<name>`) that cannot be put back, each
    /// with how many files the backup holds for it: that mode does not say which SD card a
    /// storage is, so only a phone with exactly one card can take them.
    unplaced: Vec<(String, usize)>,
    /// How many SD cards the phone has.
    cards: usize,
    /// Copies in the backup that are not jobs, each with why.
    left: Vec<Left>,
    /// Phone paths a picked restore asked for that could not be read in the backup or are no
    /// longer there.
    leftovers: Vec<String>,
    /// Folders and files in the backup that could not be read.
    unreadable: usize,
    /// Folders and entries in the backup that could not be read, so files may be missing from
    /// the list.
    unlisted: usize,
    /// Links and junctions in the backup, left alone: they could lead anywhere on this computer.
    links: usize,
    /// Each folder of the backup that goes back to the phone, as (folder, phone path).
    roots: Vec<(String, String)>,
    /// `renamed.txt`: path inside the backup to the phone path.
    renamed: BTreeMap<BackupRel, String>,
    /// `card-names.txt`: path inside the backup to its real path in the same `storage_*` folder.
    card_names: BTreeMap<BackupRel, String>,
    /// Lines of `renamed.txt` and `card-names.txt` that could not be read.
    renamed_bad: usize,
    card_names_bad: usize,
}

/// The backup folder for `folder`: the `files` folder itself works as well as its parent.
pub fn backup_root(folder: &Path) -> &Path {
    if folder.file_name().is_some_and(|n| n == "files") {
        folder.parent().unwrap_or(folder)
    } else {
        folder
    }
}

/// App folders (Android/data, Android/obb) are left out: the apps own those.
fn app_folder(rel: &str) -> bool {
    matches!(rel.to_lowercase().as_str(), "android/data" | "android/obb")
}

/// The storage folder (`files`, `sdcard_*` or `storage_*`) and the path inside it for `local`
/// in the backup, also when `local` lies in a run of the history. None for a path outside
/// those folders or in an app folder, which a files restore does not handle.
fn storage_path(root: &Path, local: &Path) -> Option<(String, String)> {
    let relative = local.strip_prefix(root).ok()?;
    let text = relative.to_string_lossy().replace('\\', "/");
    let mut parts: Vec<&str> = text.split('/').filter(|s| !s.is_empty()).collect();
    if parts.first() == Some(&HISTORY) && parts.len() >= 3 {
        parts.drain(..2);
    }
    let (top, inner) = parts.split_first()?;
    let ours = *top == "files" || top.starts_with("sdcard_") || top.starts_with("storage_");
    let inner = inner.join("/");
    if !ours || in_app_folder(&inner) {
        return None;
    }
    Some(((*top).to_string(), inner))
}

/// The files `only` asks for, by their path in the backup without `history/<run>/` and
/// `.pbenc`: one key matches the copy in the latest folder and in history.
fn asked_keys(root: &Path, only: &HashSet<PathBuf>) -> HashSet<String> {
    only.iter()
        .filter_map(|p| storage_path(root, p))
        .map(|(top, inner)| format!("{top}/{}", plain_rel(&inner)))
        .collect()
}

/// Unix seconds of the file's last change, or 0 when unknown.
fn mtime_of(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// The phone paths a restore has given out so far, as written and as the phone's storage sees
/// them, ignoring letter case. Each exact path keeps the place of its job in the list.
#[derive(Default)]
struct Taken {
    exact: HashMap<String, usize>,
    folded: HashSet<String>,
}

/// What [`Taken::take`] found.
#[derive(PartialEq)]
enum Take {
    /// The path was not taken yet (it is now).
    New,
    /// The very same path was taken: a file saved two ways, which goes back once.
    Same,
    /// Another path that differs only in capital letters was taken.
    Twin,
}

impl Taken {
    /// Whether the path is free, without taking it.
    fn look(&self, remote: &str) -> Take {
        if self.exact.contains_key(remote) {
            Take::Same
        } else if self.folded.contains(&remote.to_lowercase()) {
            Take::Twin
        } else {
            Take::New
        }
    }

    fn take(&mut self, remote: &str, at: usize) -> Take {
        let found = self.look(remote);
        if found == Take::New {
            self.folded.insert(remote.to_lowercase());
            self.exact.insert(remote.to_string(), at);
        }
        found
    }

    /// The place of the job at the exact path `remote`.
    fn place(&self, remote: &str) -> usize {
        self.exact[remote]
    }
}

/// Why a missing older copy stays left out, as `look` says: `MissingOld` when the name is free,
/// else why the name is taken.
fn why_not(take: Take) -> Why {
    match take {
        Take::New => Why::MissingOld,
        Take::Twin => Why::Twin,
        Take::Same => Why::Same,
    }
}

/// True when the files of `a` and `b` are the same file: sizes that differ tell them apart,
/// the sums listed for two plain copies decide, two sealed copies with the same time other
/// than 0 are the same, else the bytes are read with [`same_contents`].
fn copies_same(root: &Path, sums: &FoldedMap<'_, String>, a: &Job, b: &Job) -> bool {
    if a.size != b.size {
        return false;
    }
    let (a_file, b_file) = (StoredFile::at(&a.local), StoredFile::at(&b.local));
    if matches!(
        (&a_file, &b_file),
        (StoredFile::Plain(_), StoredFile::Plain(_))
    ) {
        let sum = |p: &Path| {
            let at = rel(root, p);
            let listed = BackupRel::new(&at).and_then(|key| sums.get_unique_file(root, &key));
            own_listed_sum(p, listed.map(String::as_str))
        };
        if let (Some(sa), Some(sb)) = (sum(&a.local), sum(&b.local)) {
            return sa == sb;
        }
    }
    // By the rule every backup uses to call a file unchanged, the same size and a time other
    // than 0 that matches mean the same file.
    if matches!(
        (&a_file, &b_file),
        (StoredFile::Sealed(_), StoredFile::Sealed(_))
    ) && a.mtime != 0
        && a.mtime == b.mtime
    {
        return true;
    }
    same_contents(&a_file, &b_file)
}

/// Adds the copy `job` to the files going back to `jobs`, or keeps it aside: the later copy of
/// one phone file goes back, equal times keep the copy already there, and a copy whose name
/// differs only in capital letters is a twin.
fn place_copy(jobs: &mut Vec<Job>, left: &mut Vec<Left>, taken: &mut Taken, job: Job) {
    let at = jobs.len();
    match taken.take(&job.remote, at) {
        Take::New => jobs.push(job),
        Take::Same => {
            let at = taken.place(&job.remote);
            if job.mtime > jobs[at].mtime {
                let there = std::mem::replace(&mut jobs[at], job);
                left.push(Left {
                    local: there.local,
                    remote: there.remote,
                    why: Why::Same,
                });
            } else {
                left.push(Left {
                    local: job.local,
                    remote: job.remote,
                    why: Why::Same,
                });
            }
        }
        Take::Twin => left.push(Left {
            local: job.local,
            remote: job.remote,
            why: Why::Twin,
        }),
    }
}

/// The files saved in a backup folder and the phone path each goes back to: `files` goes to
/// /sdcard, `sdcard_<card>` to that SD card when the phone has it, and `storage_<name>` (an SD
/// card saved in File transfer mode) to the phone's SD card when it has exactly one. `volumes`
/// lists the phone's cards (`ls /storage`); None keeps every card. With `only`, other files are
/// left out before the restore decides which of two copies with one phone path wins: by their
/// own path, or for an `older` version, whose copies lie elsewhere, by their name.
fn scan(
    folder: &Path,
    volumes: Option<&str>,
    only: Option<&HashSet<PathBuf>>,
    older: bool,
) -> Result<Scan, String> {
    let folder = backup_root(folder);
    let mut out = Scan::default();
    let mut roots = Vec::new();
    let mut transferred = Vec::new();
    for entry in
        fs::read_dir(folder).map_err(|e| format!("Cannot open {}: {e}", folder.display()))?
    {
        // An entry that cannot be read may be a whole storage: it is counted, never dropped.
        let Ok(entry) = entry else {
            out.unreadable += 1;
            out.unlisted += 1;
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            out.unreadable += 1;
            out.unlisted += 1;
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "files" {
            roots.push((entry.path(), "/sdcard".to_string()));
        } else if let Some(card) = name.strip_prefix("sdcard_") {
            if volumes.is_none_or(|v| v.split_whitespace().any(|v| v == card)) {
                roots.push((entry.path(), format!("/storage/{card}")));
            } else {
                let held = walk(&entry.path(), app_folder).files.len();
                out.missing.push((card.to_string(), held));
            }
        } else if let Some(name) = name.strip_prefix("storage_") {
            transferred.push((entry.path(), name.to_string()));
        }
    }
    let cards: Option<Vec<&str>> = volumes.map(|v| {
        v.split_whitespace()
            .filter(|v| !["emulated", "self"].contains(v))
            .collect()
    });
    out.cards = cards.as_ref().map_or(0, Vec::len);
    // After the phone's own folders, so a file saved both ways goes back once, from them.
    transferred.sort();
    for (path, name) in transferred {
        match cards.as_deref() {
            Some([card]) => roots.push((path, format!("/storage/{card}"))),
            None => roots.push((path, format!("/storage/{name}"))),
            Some(_) => {
                let held = walk(&path, app_folder).files.len();
                out.unplaced.push((name, held));
            }
        }
    }
    // Files asked for by name are named one by one when all of them are gone.
    let by_name = only.is_some_and(|paths| !asked_keys(folder, paths).is_empty());
    if roots.is_empty() && out.missing.is_empty() && out.unplaced.is_empty() && !by_name && !older {
        return Err(format!(
            "{NO_FILES} Choose the phone's backup folder, the one that holds the files folder."
        ));
    }
    out.missing.sort();
    // A list that cannot be read stops here: taken for an empty one, renamed files would go
    // back to the phone under their changed names, beside or instead of the real ones.
    let (renamed, renamed_bad) =
        load_renamed_counted(folder).map_err(|e| format!("Cannot read {e}"))?;
    out.renamed = renamed;
    let (card_names, card_names_bad) =
        load_names_counted(folder, CARD_NAMES).map_err(|e| format!("Cannot read {e}"))?;
    out.card_names = card_names;
    out.renamed_bad = renamed_bad;
    out.card_names_bad = card_names_bad;
    let asked = only.map(|paths| asked_keys(folder, paths));
    let renamed_map = FoldedMap::folders_only(folder, &out.renamed);
    let card_names_map = FoldedMap::folders_only(folder, &out.card_names);
    let mut taken = Taken::default();
    for (local_root, remote_root) in roots {
        let found = walk(&local_root, app_folder);
        out.unreadable += found.errors.len();
        out.unlisted += found.errors.len();
        out.links += found.links.len();
        let top = rel(folder, &local_root);
        out.roots.push((top.clone(), remote_root.clone()));
        for f in found.files {
            let key = format!("{top}/{}", f.rel);
            let wanted = match (&asked, only) {
                (Some(asked), _) if older => asked.contains(plain_rel(&key)),
                (_, Some(only)) => only.contains(&f.path),
                _ => true,
            };
            if !wanted {
                continue;
            }
            let plain_rel = plain_rel(&f.rel);
            // First of all: an older copy of a damaged file goes back under this name too.
            let remote = match restore_destination(
                folder,
                &renamed_map,
                &card_names_map,
                &top,
                &remote_root,
                plain_rel,
            ) {
                Ok(remote) => remote,
                Err(remote) => {
                    out.left.push(Left {
                        local: f.path,
                        remote,
                        why: Why::Unsafe,
                    });
                    continue;
                }
            };
            // A sealed file goes back under its own name and size.
            let Some(len) = plain_size(&f.path, f.len) else {
                out.unreadable += 1;
                out.left.push(Left {
                    local: f.path,
                    remote,
                    why: Why::NoSize,
                });
                continue;
            };
            let job = Job {
                remote,
                size: len,
                mtime: f.mtime,
                local: f.path,
            };
            place_copy(&mut out.jobs, &mut out.left, &mut taken, job);
        }
    }
    out.jobs.sort_by(|a, b| a.remote.cmp(&b.remote));
    Ok(out)
}

/// Files saved in a backup folder and the phone path each goes back to: `files` goes to
/// /sdcard, `sdcard_<card>` to that SD card when the phone has it, and an SD card saved in File
/// transfer mode to the phone's only SD card. Also returns the cards the phone lacks. App folders (Android/data, Android/obb) are left out: the apps own those, and so
/// are links, junctions and files whose phone name is not safe to write to.
/// `volumes` lists the phone's cards (`ls /storage`); None keeps every card.
pub fn saved_files(
    folder: &Path,
    volumes: Option<&str>,
) -> Result<(Vec<Job>, Vec<String>), String> {
    let scan = scan(folder, volumes, None, false)?;
    Ok((
        scan.jobs,
        scan.missing.into_iter().map(|(card, _)| card).collect(),
    ))
}

/// The copies of one phone file other than the one in `scan.jobs`, as jobs.
fn other_copies(root: &Path, left: &[Left]) -> Vec<Job> {
    left.iter()
        .filter(|l| l.why == Why::Same)
        .filter_map(|l| old_copy(root, l.local.clone(), l.remote.clone()))
        .collect()
}

/// Every file saved in a backup folder and the phone path each goes back to, as
/// [`saved_files`] lists them, or Err when part of the backup could not be read, as files may
/// be missing from the list. A sealed file of an odd length is left out: the next backup copies
/// it again.
pub(crate) fn all_saved_files(folder: &Path) -> Result<Vec<Job>, String> {
    let scan = scan(folder, None, None, false)?;
    if scan.unlisted > 0 {
        return Err(format!(
            "Part of the backup in {} could not be read.",
            folder.display()
        ));
    }
    let extra = other_copies(backup_root(folder), &scan.left);
    let mut jobs = scan.jobs;
    jobs.extend(extra);
    jobs.sort_by(|a, b| a.remote.cmp(&b.remote));
    Ok(jobs)
}

/// The phone path of the file at `plain_rel` (without `.pbenc`) inside the backup folder `top`,
/// which goes back to `remote_root`: its real name from `renamed.txt`, or for an SD card saved
/// over File transfer its real path from `card-names.txt` below `remote_root`. Err names an entry
/// of `card-names.txt` that is not inside `top`, so it cannot name a file on that card.
fn remote_for(
    root: &Path,
    renamed: &FoldedMap<'_, String>,
    cards: &FoldedMap<'_, String>,
    top: &str,
    remote_root: &str,
    plain_rel: &str,
) -> Result<String, String> {
    let key = format!("{top}/{plain_rel}");
    let key_rel = BackupRel::new(&key);
    if top.starts_with("storage_") {
        let found = match &key_rel {
            Some(k) => cards.get_file(root, k),
            None => Folded::Missing,
        };
        match found {
            Folded::Found(real) => {
                return match real.split_once('/') {
                    Some((prefix, inner))
                        if !inner.is_empty()
                            && (prefix == top
                                || (ignores_case(root) && fold_case(prefix) == fold_case(top))) =>
                    {
                        Ok(format!("{remote_root}/{inner}"))
                    }
                    _ => Err(real.clone()),
                };
            }
            Folded::Ambiguous => return Err(key),
            Folded::Missing => {}
        }
    }
    let found = match &key_rel {
        Some(k) => renamed.get_file(root, k),
        None => Folded::Missing,
    };
    match found {
        Folded::Found(real) => Ok(real.clone()),
        Folded::Ambiguous => Err(key),
        Folded::Missing => Ok(format!("{remote_root}/{plain_rel}")),
    }
}

/// [`remote_for`] checked by [`validate_restore_destination`], returning the phone path to name
/// when it is not safe to write there.
fn restore_destination(
    root: &Path,
    renamed: &FoldedMap<'_, String>,
    cards: &FoldedMap<'_, String>,
    top: &str,
    remote_root: &str,
    plain_rel: &str,
) -> Result<String, String> {
    let remote = remote_for(root, renamed, cards, top, remote_root, plain_rel)?;
    match validate_restore_destination(remote_root, &remote) {
        Ok(()) => Ok(remote),
        Err(_) => Err(remote),
    }
}

/// Imported rename mappings must stay inside the selected shared-storage root, by the phone's
/// one rule for that ([`PhonePath::new`]). The error names the path and says nothing of what
/// the caller then does, as listings, restores and the Tools all use it.
fn validate_restore_destination(root: &str, remote: &str) -> Result<(), String> {
    PhonePath::new(root, remote).map(|_| ())
}

/// `scan` as the backup was right after an older version, found with [`as_of`]; None for the
/// latest. A file a later run replaced is read from that run's history, even when the latest
/// folder no longer has it (the Duplicates tool or a hand deletion took it out); one added
/// later is left out.
fn scan_as_of(
    folder: &Path,
    volumes: Option<&str>,
    version: Option<&AsOf>,
    only: Option<&HashSet<PathBuf>>,
) -> Result<Scan, String> {
    let mut scan = scan(folder, volumes, only, version.is_some())?;
    let Some(v) = version else {
        return Ok(scan);
    };
    let root = backup_root(folder);
    let mut latest = HashSet::new();
    for j in &scan.jobs {
        latest.insert(plain_rel(&rel(root, &j.local)).to_string());
    }
    for l in &scan.left {
        latest.insert(plain_rel(&rel(root, &l.local)).to_string());
    }
    let ignores_case = crate::disk::ignores_case(root);
    let latest_folded: HashMap<String, Vec<&str>> = if ignores_case {
        let mut map: HashMap<String, Vec<&str>> = HashMap::new();
        for l in &latest {
            map.entry(crate::disk::fold_case(l))
                .or_default()
                .push(l.as_str());
        }
        map
    } else {
        HashMap::new()
    };
    let same_latest = |key: &str| -> bool {
        if latest.contains(key) {
            return true;
        }
        if !ignores_case {
            return false;
        }
        let Some(key_actual) = BackupRel::new(key).and_then(|k| stored(&root.at(&k))) else {
            return false;
        };
        let Some(candidates) = latest_folded.get(&crate::disk::fold_case(key)) else {
            return false;
        };
        let Some(key_rel) = BackupRel::new(&rel(root, &key_actual)) else {
            return false;
        };
        candidates.iter().any(|l| {
            let Some(actual) = BackupRel::new(l).and_then(|k| stored(&root.at(&k))) else {
                return false;
            };
            let Some(rel) = BackupRel::new(&rel(root, &actual)) else {
                return false;
            };
            same_file(root, &key_rel, &rel)
        })
    };
    // Each copy the version keeps, or why it is not there.
    let mut left = Vec::new();
    let mut jobs = Vec::new();
    for j in std::mem::take(&mut scan.jobs) {
        let key = rel(root, &j.local);
        let Some(local) = v.file(root, &key) else {
            continue;
        };
        if local == j.local {
            jobs.push(j);
            continue;
        }
        match old_copy(root, local.clone(), j.remote.clone()) {
            Some(job) => jobs.push(job),
            None => left.push(Left {
                local,
                remote: j.remote,
                why: Why::MissingOld,
            }),
        }
    }
    let mut taken = Taken::default();
    for (at, j) in jobs.iter().enumerate() {
        let _ = taken.take(&j.remote, at);
    }
    // A damaged latest copy counts below only where the version holds that very copy.
    let damaged = |l: &&Left| l.why == Why::NoSize;
    scan.unreadable -= scan.left.iter().filter(damaged).count();
    for mut l in std::mem::take(&mut scan.left) {
        let Some(local) = v.file(root, &rel(root, &l.local)) else {
            continue;
        };
        // A damaged latest copy says nothing of an older one.
        let older = local != l.local;
        l.local = local;
        // The file that was in its way may not be in this version.
        if matches!(l.why, Why::Twin | Why::Same) || l.why == Why::NoSize && older {
            match old_copy(root, l.local.clone(), l.remote.clone()) {
                Some(job) => {
                    place_copy(&mut jobs, &mut left, &mut taken, job);
                    continue;
                }
                None => {
                    l.why = why_not(taken.look(&l.remote));
                }
            }
        }
        scan.unreadable += usize::from(l.why == Why::NoSize);
        left.push(l);
    }
    scan.jobs = jobs;
    scan.left = left;
    let empty_latest = scan.roots.is_empty() && scan.missing.is_empty() && scan.unplaced.is_empty();
    // The card folders of the version count too, also one the latest copy no longer has.
    let mut version_tops: BTreeSet<String> = BTreeSet::new();
    for key in v.swap.keys() {
        let Some((top, inner)) = key.split_once('/') else {
            continue;
        };
        let ours = top == "files" || top.starts_with("sdcard_") || top.starts_with("storage_");
        if ours && !in_app_folder(inner) && v.file(root, key).is_some() {
            version_tops.insert(top.to_string());
        }
    }
    for (card, held) in &mut scan.missing {
        *held = held_as_of(root, v, &format!("sdcard_{card}"));
    }
    for (name, held) in &mut scan.unplaced {
        *held = held_as_of(root, v, &format!("storage_{name}"));
    }
    scan.missing.retain(|(_, held)| *held > 0);
    scan.unplaced.retain(|(_, held)| *held > 0);
    let cards: Option<Vec<&str>> = volumes.map(|volumes| {
        volumes
            .split_whitespace()
            .filter(|card| !["emulated", "self"].contains(card))
            .collect()
    });
    for top in version_tops {
        if scan.roots.iter().any(|(t, _)| *t == top) {
            continue;
        }
        if top == "files" {
            scan.roots.push((top, "/sdcard".to_string()));
        } else if let Some(card) = top.strip_prefix("sdcard_").map(str::to_string) {
            if volumes.is_none_or(|v| v.split_whitespace().any(|v| v == card)) {
                scan.roots.push((top, format!("/storage/{card}")));
            } else if !scan.missing.iter().any(|(c, _)| *c == card) {
                let held = held_as_of(root, v, &top);
                scan.missing.push((card, held));
            }
        } else if let Some(name) = top.strip_prefix("storage_").map(str::to_string) {
            match cards.as_deref() {
                Some([card]) => scan.roots.push((top, format!("/storage/{card}"))),
                None => scan.roots.push((top, format!("/storage/{name}"))),
                Some(_) => {
                    if !scan.unplaced.iter().any(|(n, _)| *n == name) {
                        let held = held_as_of(root, v, &top);
                        scan.unplaced.push((name, held));
                    }
                }
            }
        }
    }
    scan.missing.sort();
    scan.unplaced.sort();
    let asked = only.map(|paths| asked_keys(root, paths));
    let mut only_old: Vec<(&String, &PathBuf)> = v
        .swap
        .iter()
        .filter(|(key, _)| !same_latest(key.as_str()))
        .filter(|(key, _)| {
            asked
                .as_ref()
                .is_none_or(|asked| asked.contains(plain_rel(key)))
        })
        .collect();
    only_old.sort();
    let renamed_map = FoldedMap::folders_only(root, &scan.renamed);
    let card_names_map = FoldedMap::folders_only(root, &scan.card_names);
    for (key, _) in only_old {
        let Some((top, inner)) = key.split_once('/') else {
            continue;
        };
        // Apps come from the latest, personal data has its own restore, and a card the phone
        // lacks is named by `scan`.
        let Some((_, remote_root)) = scan.roots.iter().find(|(t, _)| t == top) else {
            continue;
        };
        if in_app_folder(inner) {
            continue;
        }
        let Some(local) = v.file(root, key) else {
            continue;
        };
        let remote =
            match restore_destination(root, &renamed_map, &card_names_map, top, remote_root, inner)
            {
                Ok(remote) => remote,
                Err(remote) => {
                    scan.left.push(Left {
                        local,
                        remote,
                        why: Why::Unsafe,
                    });
                    continue;
                }
            };
        match old_copy(root, local.clone(), remote.clone()) {
            Some(job) => place_copy(&mut scan.jobs, &mut scan.left, &mut taken, job),
            None => {
                let why = why_not(taken.look(&remote));
                scan.left.push(Left { local, remote, why });
            }
        }
    }
    scan.jobs.sort_by(|a, b| a.remote.cmp(&b.remote));
    let by_name = only.is_some_and(|paths| !asked_keys(root, paths).is_empty());
    if empty_latest
        && scan.jobs.is_empty()
        && scan.left.is_empty()
        && scan.missing.is_empty()
        && scan.unplaced.is_empty()
        && !by_name
    {
        return Err(format!("{NO_FILES} Choose another version."));
    }
    Ok(scan)
}

/// How many files of `v` lie in the backup folder `top`, app folders aside: those still in the
/// latest copy and those kept in history.
fn held_as_of(root: &Path, v: &AsOf, top: &str) -> usize {
    let any_case = ignores_case(root);
    let mut keys: BTreeSet<String> = BTreeSet::new();
    let mut swap_folded: HashMap<String, Vec<String>> = HashMap::new();
    for key in v.swap.keys() {
        if let Some(inner) = key.strip_prefix(&format!("{top}/"))
            && !in_app_folder(inner)
        {
            let plain = plain_rel(key).to_string();
            if any_case {
                swap_folded
                    .entry(fold_case(&plain))
                    .or_default()
                    .push(plain.clone());
            }
            keys.insert(plain);
        }
    }
    if let Some(dir) = BackupRel::new(top).map(|rel| root.at(&rel))
        && crate::disk::is_plain_dir(&dir)
    {
        for f in walk(&dir, app_folder).files {
            let key = format!("{top}/{}", f.rel);
            let plain = plain_rel(&key);
            if in_app_folder(&f.rel) || v.file(root, &key).is_none() {
                continue;
            }
            let covered_by_swap = any_case
                && !keys.contains(plain)
                && swap_folded.get(&fold_case(plain)).is_some_and(|list| {
                    BackupRel::new(plain).is_some_and(|a| {
                        list.iter().any(|s| {
                            BackupRel::new(s)
                                .is_some_and(|b| crate::backup::same_file_or_gone(root, &a, &b))
                        })
                    })
                });
            if !covered_by_swap {
                keys.insert(plain.to_string());
            }
        }
    }
    keys.into_iter()
        .filter(|key| v.file(root, key).is_some())
        .count()
}

/// The restore of an older copy kept in history at `local`, which goes back to `remote`. None
/// when it is not there as a plain file inside the backup: a copy reached through a link or
/// junction could be anywhere on this computer.
fn old_copy(root: &Path, local: PathBuf, remote: String) -> Option<Job> {
    if !no_link_below(root, &local) {
        return None;
    }
    let meta = fs::symlink_metadata(&local).ok().filter(|m| m.is_file())?;
    Some(Job {
        size: plain_size(&local, meta.len())?,
        mtime: mtime_of(&local),
        local,
        remote,
    })
}

/// The phone path `local` would go back to, or None for a path a files restore does not handle.
fn remote_of(
    root: &Path,
    scan: &Scan,
    renamed: &FoldedMap<'_, String>,
    cards: &FoldedMap<'_, String>,
    local: &Path,
) -> Option<String> {
    let (top, inner) = storage_path(root, local)?;
    let remote_root = scan
        .roots
        .iter()
        .find(|(t, _)| *t == top)
        .map(|(_, r)| r.clone())
        .unwrap_or_else(|| match top.as_str() {
            "files" => "/sdcard".to_string(),
            _ => match top.strip_prefix("sdcard_") {
                Some(card) => format!("/storage/{card}"),
                None => format!("/storage/{}", top.strip_prefix("storage_").unwrap_or(&top)),
            },
        });
    Some(
        remote_for(root, renamed, cards, &top, &remote_root, plain_rel(&inner))
            .unwrap_or_else(|entry| entry),
    )
}

/// The phone paths `only` asked for that are neither jobs nor named by `scan.left`, skipping
/// paths a files restore does not handle and files of a missing card already counted there.
fn leftovers(root: &Path, scan: &Scan, only: &HashSet<PathBuf>, jobs: &[Job]) -> Vec<String> {
    let jobs: HashSet<&Path> = jobs.iter().map(|j| j.local.as_path()).collect();
    let named: HashSet<&Path> = scan
        .left
        .iter()
        .filter(|l| l.why != Why::NoSize)
        .map(|l| l.local.as_path())
        .collect();
    let renamed = FoldedMap::folders_only(root, &scan.renamed);
    let cards = FoldedMap::folders_only(root, &scan.card_names);
    let mut found: Vec<String> = only
        .iter()
        .filter(|p| !jobs.contains(p.as_path()) && !named.contains(p.as_path()))
        .filter_map(|p| {
            let (top, _) = storage_path(root, p)?;
            let missing = top
                .strip_prefix("sdcard_")
                .is_some_and(|card| scan.missing.iter().any(|(c, _)| c == card));
            let unplaced = top
                .strip_prefix("storage_")
                .is_some_and(|name| scan.unplaced.iter().any(|(n, _)| n == name));
            if missing || unplaced {
                return None;
            }
            remote_of(root, scan, &renamed, &cards, p)
        })
        .collect();
    found.sort();
    found
}

/// True for a path in a phone storage that lies in an app folder (Android/data, Android/obb).
fn in_app_folder(inner: &str) -> bool {
    let mut parts = inner.split('/');
    match (parts.next(), parts.next()) {
        (Some(a), Some(b)) => app_folder(&format!("{a}/{b}")),
        _ => false,
    }
}

/// Every file a backup could restore, and what could not be listed.
#[derive(Debug, Default)]
pub struct Listing {
    /// Each file with its size and time (Unix seconds), in phone-path order.
    pub files: Vec<(PathBuf, u64, i64)>,
    /// The phone path each file goes back to, in the same order as `files`.
    pub remotes: Vec<String>,
    /// Files and folders in the backup that could not be read.
    pub unreadable: usize,
    /// Links and junctions in the backup, left alone.
    pub links: usize,
    /// Phone paths of files whose names are not safe to write to on the phone.
    pub unsafe_names: Vec<String>,
    /// Phone paths of files of the version whose older copy is missing from the history.
    pub missing_old: Vec<String>,
    /// Phone paths that differ from another file's only in capital letters.
    pub case_twins: Vec<String>,
    /// Lines of `renamed.txt` and `card-names.txt` that could not be read.
    pub renamed_bad: usize,
    pub card_names_bad: usize,
}

impl Listing {
    /// What the list leaves out because it could not be read, is a link, has a name not safe
    /// on the phone or lost its older copy, or None.
    pub fn note(&self) -> Option<String> {
        let mut lines = name_lines(
            &self.unsafe_names,
            &self.missing_old,
            &self.case_twins,
            "left out",
        );
        lines.extend(unread_lines(self.unreadable, self.links, "left out"));
        lines.extend(renamed_damage_note(self.renamed_bad));
        lines.extend(card_names_damage_note(self.card_names_bad));
        (!lines.is_empty()).then(|| lines.join(" "))
    }
}

/// [`backup_files`] with what could not be listed.
pub fn backup_listing(folder: &Path, version: Option<&str>) -> Result<Listing, String> {
    let root = backup_root(folder);
    let version = version.map(|name| as_of(root, name)).transpose()?;
    let scan = scan_as_of(folder, None, version.as_ref(), None)?;
    let names = |why: Why| {
        scan.left
            .iter()
            .filter(|l| l.why == why)
            .map(|l| l.remote.clone())
            .collect()
    };
    let mut entries: Vec<(String, (PathBuf, u64, i64))> = scan
        .jobs
        .iter()
        .map(|j| (j.remote.clone(), (j.local.clone(), j.size, j.mtime)))
        .collect();
    entries.extend(
        other_copies(root, &scan.left)
            .into_iter()
            .map(|j| (j.remote, (j.local, j.size, j.mtime))),
    );
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.0.cmp(&b.1.0)));
    let (remotes, files) = entries.into_iter().unzip();
    Ok(Listing {
        files,
        remotes,
        unreadable: scan.unreadable,
        links: scan.links,
        unsafe_names: names(Why::Unsafe),
        missing_old: names(Why::MissingOld),
        case_twins: names(Why::Twin),
        renamed_bad: scan.renamed_bad,
        card_names_bad: scan.card_names_bad,
    })
}

/// Every file a backup could restore, with its size and time (Unix seconds), in phone-path
/// order, as of run `version` (None: the latest). Folders it could not read are left out
/// without a word: [`backup_listing`] counts them.
pub fn backup_files(
    folder: &Path,
    version: Option<&str>,
) -> Result<Vec<(PathBuf, u64, i64)>, String> {
    Ok(backup_listing(folder, version)?.files)
}

/// True when `e`, from a listing, says the backup holds no phone files at all.
pub fn no_files_saved(e: &str) -> bool {
    e.starts_with(NO_FILES)
}

/// What is said of files `what` (left out, not put back) as their phone names are not safe to
/// write to (`unsafe_names`), as the older copies of the version are missing (`missing_old`), or
/// as another file's name differs only in capital letters (`case_twins`).
fn name_lines(
    unsafe_names: &[String],
    missing_old: &[String],
    case_twins: &[String],
    what: &str,
) -> Vec<String> {
    let are = |n: usize| if n == 1 { "is" } else { "are" };
    let examples = |list: &[String]| list.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    let mut said = Vec::new();
    if !unsafe_names.is_empty() {
        let n = unsafe_names.len();
        said.push(format!(
            "{} {} {what} because their names on the phone are not safe to write to, for example {}.",
            files(n),
            are(n),
            examples(unsafe_names)
        ));
    }
    if !missing_old.is_empty() {
        let n = missing_old.len();
        said.push(format!(
            "{} of that version {} {what} because the older {} kept in the backup's history {} missing, for example {}.",
            files(n),
            are(n),
            if n == 1 { "copy" } else { "copies" },
            are(n),
            examples(missing_old)
        ));
    }
    if !case_twins.is_empty() {
        let n = case_twins.len();
        said.push(format!(
            "{} {} {what} because another file in the backup has the same name apart from capital letters, and the phone cannot keep both, for example {}.",
            files(n),
            are(n),
            examples(case_twins)
        ));
    }
    said
}

/// Lines for the files and folders of a backup that could not be read and the links left
/// alone; what they hold is `what` ("not put back", "left out").
fn unread_lines(unreadable: usize, links: usize, what: &str) -> Vec<String> {
    let mut said = Vec::new();
    if unreadable > 0 {
        said.push(format!(
            "{} in the backup could not be read, so what {} is {what}.",
            match unreadable {
                1 => "1 file or folder".to_string(),
                n => format!("{} files or folders", count(n)),
            },
            if unreadable == 1 {
                "it holds"
            } else {
                "they hold"
            }
        ));
    }
    if links > 0 {
        said.push(format!(
            "{} in the backup {} left alone: a link can lead anywhere on this computer.",
            match links {
                1 => "1 link or shortcut folder".to_string(),
                n => format!("{} links or shortcut folders", count(n)),
            },
            were(links)
        ));
    }
    said
}

/// The checksums of the backup `root`, or None for a backup from before checksums. Err when the
/// file is there but cannot be read: every file would then look cut off.
pub(crate) fn backup_sums(root: &Path) -> Result<Option<BTreeMap<BackupRel, String>>, String> {
    if !root.at(&BackupRel::fixed(CHECKSUMS)).exists() {
        return Ok(None);
    }
    load_sums(root)
        .map(Some)
        .map_err(|e| format!("Cannot read {e}"))
}

/// True when the checksum file of the backup `root` was changed since it was signed: a signed
/// file that is gone, and on a backup whose lists are signed one with no signature, count as
/// changed too (see `password::check_list`). A file that cannot be read is not: reading its
/// checksums stops the restore instead.
fn sums_changed(root: &Path) -> bool {
    let bytes = match fs::read(root.at(&BackupRel::fixed(CHECKSUMS))) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => return false,
        Ok(bytes) => bytes,
    };
    check_list(root, CHECKSUMS, &bytes) == ListCheck::Changed
}

/// Files of the latest backup in `root` that have no checksum in `sums` although the backup
/// keeps them: a copy cut off by a Stop or a crash never gets one, so it may not be whole.
/// Empty for a backup from before checksums (no `sums`). Copies from history were moved there
/// whole.
fn not_whole(root: &Path, sums: Option<&FoldedMap<'_, String>>, jobs: &[Job]) -> HashSet<PathBuf> {
    let Some(sums) = sums else {
        return HashSet::new();
    };
    let history = root.at(&BackupRel::fixed(HISTORY));
    jobs.iter()
        .map(|j| &j.local)
        .filter(|p| {
            if p.starts_with(&history) {
                return false;
            }
            let at = rel(root, p);
            !BackupRel::new(&at).is_some_and(|key| sums.get_unique_file(root, &key).is_some())
        })
        .cloned()
        .collect()
}

/// The SHA-256 each plain file of `jobs` is checked against just before it is sent: its line
/// in the backup's checksums `sums`, or for an older copy kept in history, the sum the run that
/// replaced it recorded. Sealed files are left out, as opening one checks it. A file with no
/// sum is not listed and goes as before.
fn expected_sums(
    root: &Path,
    sums: Option<&FoldedMap<'_, String>>,
    jobs: &[Job],
    version: Option<&AsOf>,
) -> HashMap<PathBuf, String> {
    let history = root.at(&BackupRel::fixed(HISTORY));
    jobs.iter()
        .filter_map(|j| {
            let listed = if j.local.starts_with(&history) {
                version?.sum_of(&j.local)
            } else {
                let at = rel(root, &j.local);
                let key = BackupRel::new(&at)?;
                sums?.get_unique_file(root, &key).map(String::as_str)
            };
            let sum = own_listed_sum(&j.local, listed)?;
            Some((j.local.clone(), sum.to_string()))
        })
        .collect()
}

/// True when the file at `path` has the SHA-256 `sum`; None when it cannot be read, or `stop`
/// ended the reading.
fn matches_sum(path: &Path, sum: &str, stop: &dyn Fn() -> bool) -> Option<bool> {
    plain_sha256_until(path, stop)
        .ok()
        .map(|h| hex(&h).eq_ignore_ascii_case(sum))
}

/// `batch` split into the files whose copy on this computer no longer has its SHA-256 in
/// `want` (changed or damaged since the backup), and the rest. A file with no sum in `want` is
/// not checked; nor is one that cannot be read, which fails when it is sent. None once `stop`
/// says to end: a file not read to its end is neither changed nor checked.
fn changed_since_backup<'a>(
    batch: Vec<&'a Job>,
    want: &HashMap<PathBuf, String>,
    stop: &dyn Fn() -> bool,
) -> Option<(Vec<&'a Job>, Vec<&'a Job>)> {
    let split = batch.into_iter().partition(|j| {
        want.get(&j.local)
            .is_some_and(|sum| !stop() && matches_sum(&j.local, sum, stop) == Some(false))
    });
    (!stop()).then_some(split)
}

/// The numbers of the copies at `at` whose SHA-256 on the phone, from `sha256sum` output, is
/// not the one in `sums` for them: damaged on the way, or not there whole. A copy the phone
/// gave no sum for, or whose batch did not answer, counts as damaged too. A copy whose sum
/// could not be made on this computer is left to the size check.
fn differ_on_phone(said: &Each, at: &[&str], sums: &[Option<String>]) -> HashSet<usize> {
    let on_phone = phone_sums(&said.out);
    at.iter()
        .zip(sums)
        .enumerate()
        .filter(|(_, (path, sum))| {
            let Some(sum) = sum else { return false };
            said.unanswered.iter().any(|u| u == *path)
                || !on_phone
                    .get(*path)
                    .is_some_and(|s| s.eq_ignore_ascii_case(sum))
        })
        .map(|(i, _)| i)
        .collect()
}

/// Lines for what the backup holds but cannot put back. `left_out` are files without a
/// checksum (see `not_whole`).
fn left_out_lines(scan: &Scan, left_out: &[&Job]) -> Vec<String> {
    let are = |n: usize| if n == 1 { "is" } else { "are" };
    let examples =
        |list: &mut dyn Iterator<Item = &str>| list.take(3).collect::<Vec<_>>().join(", ");
    let mut said = Vec::new();
    if !left_out.is_empty() {
        let n = left_out.len();
        said.push(format!(
            "{} {} not put back because the backup has no checksum for them, so they may not have been saved whole, for example {}. Back up the phone again to save them whole.",
            files(n),
            are(n),
            examples(&mut left_out.iter().map(|j| j.remote.as_str()))
        ));
    }
    let names = |why: Why| {
        scan.left
            .iter()
            .filter(|l| l.why == why)
            .map(|l| l.remote.clone())
            .collect::<Vec<_>>()
    };
    said.extend(name_lines(
        &names(Why::Unsafe),
        &names(Why::MissingOld),
        &names(Why::Twin),
        "not put back",
    ));
    let same = names(Why::Same);
    if !same.is_empty() {
        let n = same.len();
        said.push(format!(
            "{} {} not put back because another copy of the same file on the phone goes back instead, for example {}.",
            files(n),
            are(n),
            examples(&mut same.iter().map(String::as_str))
        ));
    }
    if !scan.leftovers.is_empty() {
        let n = scan.leftovers.len();
        let (them, be) = if n == 1 {
            ("it", "is")
        } else {
            ("they", "are")
        };
        said.push(format!(
            "{} {} not put back because {} could not be read in the backup or {} no longer there, for example {}.",
            files(n),
            are(n),
            them,
            be,
            scan.leftovers
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    said.extend(unread_lines(scan.unreadable, scan.links, "not put back"));
    said.extend(renamed_damage_note(scan.renamed_bad));
    said.extend(card_names_damage_note(scan.card_names_bad));
    if !scan.missing.is_empty() {
        let cards: Vec<String> = scan.missing.iter().map(|(c, _)| c.clone()).collect();
        let held: usize = scan.missing.iter().map(|(_, n)| n).sum();
        said.push(format!(
            "This phone has no SD card named {}, so the {} saved from it cannot be restored.",
            or_list(&cards),
            files(held)
        ));
    }
    for (name, held) in &scan.unplaced {
        said.push(match scan.cards {
            0 => format!(
                "This phone has no SD card, so the {} saved from {name} in File transfer mode cannot be restored.",
                files(*held)
            ),
            _ => format!(
                "This phone has more than one SD card, and File transfer mode does not say which one {name} was, so the {} saved from it cannot be restored.",
                files(*held)
            ),
        });
    }
    said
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
            // A sealed copy is named for the file it holds, not with its `.pbenc` ending.
            let name = plain_path(path)
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase());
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

/// The media volumes for Android 10 and later to rescan after files reached `storages`
/// ("/sdcard" or "/storage/<card>"): the phone's own is `external_primary`, an SD card's is its
/// name in lower case.
fn scan_volumes(storages: &BTreeSet<String>) -> Vec<String> {
    storages
        .iter()
        .map(|s| match s.strip_prefix("/storage/") {
            Some(card) => card.to_lowercase(),
            None => "external_primary".to_string(),
        })
        .collect()
}

/// Asks Android 10 and later to rescan the media volumes of `storages`, so the Gallery shows the
/// restored files without a restart. False when a volume's scan failed or got no answer: then
/// only a restart brings the Gallery up to date.
pub(crate) fn rescan(device: &dyn Device, storages: &BTreeSet<String>) -> bool {
    let failed = scan_volumes(storages)
        .iter()
        .filter(|volume| {
            let said = device.shell_each(
                "content call --uri content://media --method scan_volume --arg",
                &[volume.as_str()],
            );
            !said.unanswered.is_empty()
                || said.out.contains("Error")
                || said.out.contains("Exception")
        })
        .count();
    failed == 0
}

/// "/sdcard" or "/storage/<card>": the storage a phone path is on.
pub(crate) fn storage_of(remote: &str) -> String {
    if remote.starts_with("/sdcard/") {
        "/sdcard".into()
    } else {
        remote.splitn(4, '/').take(3).collect::<Vec<_>>().join("/")
    }
}

/// True when a file must be pushed on its own to its full phone path: pushing into a folder
/// keeps the local name, and this file's phone name is another (see `renamed.txt`).
fn alone(job: &Job) -> bool {
    plain_path(&job.local).file_name().and_then(|n| n.to_str()) != job.remote.rsplit('/').next()
}

/// The folder of a phone path.
fn phone_dir(remote: &str) -> &str {
    remote.rsplit_once('/').map_or("/sdcard", |d| d.0)
}

/// The file name at the end of a phone path.
fn phone_name(remote: &str) -> &str {
    remote.rsplit('/').next().unwrap_or(remote)
}

/// At most this many files go in one batch, and in one `adb push`: 100 paths of at most 240
/// characters stay under Windows' 32,767-character command line.
const BATCH_FILES: usize = 100;

/// At most this many bytes of plain copies (opened sealed files, long paths) are made for one
/// batch, so a batch of videos does not fill this computer's temp folder.
const BATCH_COPIES: u64 = 1_000_000_000;

/// Folders share a batch while it holds at most this many bytes. The phone lines of a batch take
/// long only beside small files, and after an unplug a whole batch is sent again.
const BATCH_SHARED: u64 = 64_000_000;

/// The files of one phone folder in a batch.
struct FolderPart<'a> {
    dir: &'a str,
    jobs: Vec<&'a Job>,
}

/// The batches a restore of `jobs` sends, a folder at a time: each file goes with the ones before
/// it while the limits above allow, never with files of another storage.
fn plan_batches(jobs: &[Job]) -> Vec<Vec<FolderPart<'_>>> {
    let mut by_dir: BTreeMap<&str, Vec<&Job>> = BTreeMap::new();
    for job in jobs {
        by_dir.entry(phone_dir(&job.remote)).or_default().push(job);
    }
    let mut batches: Vec<Vec<FolderPart>> = Vec::new();
    // What the last batch holds: files, bytes, and bytes of plain copies.
    let (mut held, mut bytes, mut copies) = (0, 0u64, 0u64);
    for job in by_dir.into_values().flatten() {
        let dir = phone_dir(&job.remote);
        let copy = match super::scratch::needs_copy(&job.local) {
            true => job.size,
            false => 0,
        };
        let before = batches.last().and_then(|b| b.last()).map(|p| p.dir);
        let same = before == Some(dir);
        let shares = before.is_some_and(|b| storage_of(b) == storage_of(dir))
            && bytes.saturating_add(job.size) <= BATCH_SHARED;
        let room = held < BATCH_FILES && (copy == 0 || copies.saturating_add(copy) <= BATCH_COPIES);
        let joins = room && (same || shares);
        if !joins {
            batches.push(Vec::new());
            (held, bytes, copies) = (0, 0, 0);
        }
        if let Some(batch) = batches.last_mut() {
            match batch.last_mut() {
                Some(part) if same => part.jobs.push(job),
                _ => batch.push(FolderPart {
                    dir,
                    jobs: vec![job],
                }),
            }
        }
        held += 1;
        bytes = bytes.saturating_add(job.size);
        copies = copies.saturating_add(copy);
    }
    batches
}

/// The pushes for the files of one phone folder: batches of files that keep their names, then
/// each file whose name changed on its own.
fn plan_pushes<'a>(group: &[&'a Job]) -> Vec<Vec<&'a Job>> {
    let (single, many): (Vec<&Job>, Vec<&Job>) = group.iter().partition(|j| alone(j));
    let mut out: Vec<Vec<&Job>> = Vec::new();
    let mut copies = 0;
    for job in many {
        let copy = if super::scratch::needs_copy(&job.local) {
            job.size
        } else {
            0
        };
        match out.last_mut() {
            Some(last)
                if last.len() < BATCH_FILES && (copy == 0 || copies + copy <= BATCH_COPIES) =>
            {
                last.push(job);
                copies += copy;
            }
            _ => {
                out.push(vec![job]);
                copies = copy;
            }
        }
    }
    out.extend(single.into_iter().map(|j| vec![j]));
    out
}

/// What [`send_direct`] did with a batch.
struct Direct<'a> {
    /// The files sent, whole or cut short by Stop or an unplug: the check on the phone tells.
    sent: Vec<&'a Job>,
    /// With sums asked for, the SHA-256 of what was read of each file of `sent`, in order.
    sums: Vec<Option<String>>,
    /// The files the direct way did not take: every one when the phone has no direct way.
    left: Vec<&'a Job>,
}

/// Sends the files of `batch`, all on one storage, to the phone paths `at` the direct way
/// ([`Device::send`]), each read straight from the backup, opened if sealed: no plain copy is
/// made. With `sums`, each one's SHA-256 is made as it is read, unless it is plain and was just
/// checked against its sum in `want`, which is then that of the bytes sent.
fn send_direct<'a>(
    device: &dyn Device,
    inside: &Inside,
    batch: &[&'a Job],
    at: &[String],
    sums: bool,
    want: &HashMap<PathBuf, String>,
) -> Direct<'a> {
    let storage = batch.first().map(|j| storage_of(&j.remote) + "/");
    let storage = storage.unwrap_or_default();
    let slots: Vec<RefCell<Option<ReadSum>>> = batch.iter().map(|_| RefCell::new(None)).collect();
    let mut files: Vec<Outgoing> = batch
        .iter()
        .zip(at)
        .zip(&slots)
        .map(|((job, at), slot)| {
            let known = !super::scratch::needs_copy(&job.local) && want.contains_key(&job.local);
            let hash = sums && !known;
            Outgoing {
                name: at.strip_prefix(&storage).unwrap_or(at),
                mtime: job.mtime,
                open: Box::new(move || {
                    let stored = locate(&job.local).ok_or(std::io::ErrorKind::NotFound)?;
                    if !hash {
                        return stored.open_inside(inside);
                    }
                    let (bytes, sum) = stored.open_hashed_inside(inside)?;
                    *slot.borrow_mut() = Some(sum);
                    Ok(bytes)
                }),
            }
        })
        .collect();
    let Some(how) = device.send(&mut files, &storage) else {
        return Direct {
            sent: Vec::new(),
            sums: Vec::new(),
            left: batch.to_vec(),
        };
    };
    drop(files);
    let mut direct = Direct {
        sent: Vec::new(),
        sums: Vec::new(),
        left: Vec::new(),
    };
    for ((job, slot), how) in batch.iter().zip(slots).zip(how) {
        if how == Sent::Push {
            direct.left.push(job);
            continue;
        }
        if sums {
            let read = slot.into_inner().map(|s| s.hex());
            direct
                .sums
                .push(read.or_else(|| want.get(&job.local).cloned()));
        }
        direct.sent.push(job);
    }
    direct
}

/// Copies the photos and files of a backup back to the phone, skipping any file the phone
/// already has, so restoring twice copies nothing twice and nothing on the phone is replaced.
/// With `check`, copies nothing and says what a restore would do. `only` limits it to those
/// files of the backup, and `version` to the backup as of that older version, found with
/// [`as_of`]. Also returns how many files could not be copied. When the phone does not say how
/// much space is free, nothing is copied: see [`SPACE_UNKNOWN`].
pub fn restore_files(
    device: &dyn Device,
    folder: &Path,
    only: Option<&HashSet<PathBuf>>,
    version: Option<&AsOf>,
    check: bool,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    restore_files_as(
        device,
        folder,
        only,
        version,
        check,
        &Pick::default(),
        report,
    )
}

/// `restore_files` with the restore choices in `pick`: with `space_unknown_ok`, files are copied
/// even though the phone did not say how much space is free, as the user chose, and with
/// `check_before_restore` each file is checked against its checksum just before it is sent.
fn restore_files_as(
    device: &dyn Device,
    folder: &Path,
    only: Option<&HashSet<PathBuf>>,
    version: Option<&AsOf>,
    check: bool,
    pick: &Pick,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    if !device.connected() {
        return Err(JobError::Disconnected.into());
    }
    crate::job::watch_phone(device);
    // A failed check would look like a phone without its SD card.
    let Some(volumes) = storage_names(&device.shell(STORAGES).unwrap_or_default()) else {
        return Err(device
            .interrupted()
            .map_or_else(|| NO_STORAGES.into(), String::from));
    };
    let mut scan = scan_as_of(folder, Some(&volumes.join(" ")), version, only)?;
    let mut jobs = std::mem::take(&mut scan.jobs);
    jobs.retain(|j| only.is_none_or(|o| o.contains(&j.local)));
    // A restore of picked files, or a transfer, speaks of the files asked for alone; those it
    // leaves out are said, as nobody else does in a transfer.
    if let Some(only) = only {
        let root = backup_root(folder);
        scan.left.retain(|l| only.contains(&l.local));
        scan.unreadable = 0;
        scan.links = 0;
        let picked_in = |top: &str| {
            only.iter()
                .filter(|p| storage_path(root, p).is_some_and(|(t, _)| t == top))
                .count()
        };
        for (card, held) in &mut scan.missing {
            *held = picked_in(&format!("sdcard_{card}"));
        }
        for (name, held) in &mut scan.unplaced {
            *held = picked_in(&format!("storage_{name}"));
        }
        scan.missing.retain(|(_, held)| *held > 0);
        scan.unplaced.retain(|(_, held)| *held > 0);
        scan.leftovers = leftovers(root, &scan, only, &jobs);
        scan.left.retain(|l| l.why != Why::NoSize);
    }
    let unlocked = |jobs: &[Job]| match first_locked(jobs.iter().map(|j| j.local.as_path())) {
        Some(root) => {
            report(Msg::Locked(root));
            Err(String::from(JobError::Locked))
        }
        None => Ok(()),
    };
    unlocked(&jobs)?;
    // A copy that may not be whole is never pushed: it would count as on the phone from then on.
    let root = backup_root(folder);
    let sums = backup_sums(root)?;
    let empty = BTreeMap::new();
    let listed = sums.as_ref().unwrap_or(&empty);
    let folded_sums = FoldedMap::new(root, listed);
    let sums_map = sums.as_ref().map(|_| &folded_sums);
    let cut = not_whole(root, sums_map, &jobs);
    let (mut left_out, mut jobs): (Vec<Job>, Vec<Job>) =
        jobs.into_iter().partition(|j| cut.contains(&j.local));
    // Of two copies of one phone file, the other goes back when the first may not be whole.
    let mut open: HashSet<String> = left_out.iter().map(|j| j.remote.clone()).collect();
    let mut fallback: BTreeMap<String, Vec<Left>> = BTreeMap::new();
    let mut left = Vec::new();
    for l in std::mem::take(&mut scan.left) {
        if l.why == Why::Same && open.contains(&l.remote) {
            fallback.entry(l.remote.clone()).or_default().push(l);
        } else {
            left.push(l);
        }
    }
    for (remote, candidates) in fallback {
        let mut entries: Vec<(Left, Option<Job>)> = candidates
            .into_iter()
            .map(|l| {
                let job = old_copy(root, l.local.clone(), l.remote.clone());
                (l, job)
            })
            .collect();
        entries
            .sort_by_key(|(_, job)| std::cmp::Reverse(job.as_ref().map_or(i64::MIN, |j| j.mtime)));
        let mut chosen = false;
        for (l, job) in entries {
            if chosen {
                left.push(l);
                continue;
            }
            match job {
                Some(j) if not_whole(root, sums_map, std::slice::from_ref(&j)).is_empty() => {
                    open.remove(&remote);
                    jobs.push(j);
                    chosen = true;
                }
                Some(j) => left_out.push(j),
                None => scan.leftovers.push(l.remote),
            }
        }
    }
    // Each other copy is said only when it holds another file than the one going back.
    let going: HashMap<&str, &Job> = jobs.iter().map(|j| (j.remote.as_str(), j)).collect();
    let mut kept = Vec::new();
    for l in left {
        let same = l.why == Why::Same
            && going.get(l.remote.as_str()).is_some_and(|job| {
                old_copy(root, l.local.clone(), l.remote.clone())
                    .is_some_and(|copy| copies_same(root, &folded_sums, job, &copy))
            });
        if !same {
            kept.push(l);
        }
    }
    scan.left = kept;
    jobs.sort_by(|a, b| a.remote.cmp(&b.remote));
    // A copy that goes back in place of another may be locked where that one was not.
    unlocked(&jobs)?;
    let left_out: Vec<&Job> = left_out.iter().collect();
    let left_out_said = left_out_lines(&scan, &left_out);
    let want = if pick.check_before_restore && !check {
        expected_sums(backup_root(folder), sums_map, &jobs, version)
    } else {
        HashMap::new()
    };

    report(Msg::Status("Checking what is already on the phone…".into()));
    let roots: BTreeSet<String> = jobs.iter().map(|j| storage_of(&j.remote)).collect();
    let (mut on_phone, mut listed) = (HashSet::new(), true);
    for root in &roots {
        let said = device
            .shell(&format!(
                "find {}/ -type f 2>&1; echo {LISTED}$?",
                sh_quote(root)
            ))
            .unwrap_or_default();
        match phone_files(&said) {
            // Android's shared storage ignores letter case, so compare names in lower case.
            Some(files) => on_phone.extend(files.map(str::to_lowercase)),
            None => {
                listed = false;
                break;
            }
        }
    }
    if stopped() {
        return Err("You stopped the restore. Nothing was copied.".into());
    }
    if !device.connected() {
        return Err(DISCONNECTED_RESTORE.into());
    }
    // Without the whole list every file would count as missing: the numbers would be wrong,
    // and a nearly full phone could be told there is not enough space.
    if !listed {
        return Err(NOT_LISTED.into());
    }
    let (already, jobs): (Vec<Job>, Vec<Job>) = jobs
        .into_iter()
        .partition(|j| on_phone.contains(&j.remote.to_lowercase()));

    let to_copy = jobs.len();
    let needed = jobs.iter().map(|j| j.size).sum::<crate::disk::Bytes>().0;
    // Each storage (the phone, an SD card) has its own free space.
    let mut unknown = Vec::new();
    for root in &roots {
        let here: u64 = jobs
            .iter()
            .filter(|j| storage_of(&j.remote) == *root)
            .map(|j| j.size)
            .sum::<crate::disk::Bytes>()
            .0;
        if here == 0 {
            continue;
        }
        let place = if root == "/sdcard" {
            "the phone"
        } else {
            "the SD card"
        };
        match free_space(device, root) {
            Some(free) => room(place, here, free)?,
            None => unknown.push(format!(
                "{SPACE_UNKNOWN} {place}, where the restore needs {}.",
                size(here)
            )),
        }
    }
    let space_said = space_lines(unknown, check, pick.space_unknown_ok)?;
    if check {
        let mut newest: Vec<&Job> = jobs.iter().collect();
        newest.sort_by_key(|j| std::cmp::Reverse(j.mtime));
        report(Msg::Preview(Row {
            kind: "Files",
            part: Part::Files,
            in_backup: to_copy.saturating_add(already.len()),
            already: already.len(),
            add: to_copy,
            bytes: Some(needed),
            examples: newest
                .iter()
                .take(EXAMPLES)
                .map(|j| preview::file_name(&j.remote))
                .collect(),
        }));
        let (same, other) = same_size(device, &already.iter().collect::<Vec<_>>());
        let msg = format!(
            "Files: will copy {} ({}) to the phone. {} already on the phone will be skipped; nothing is replaced.",
            files(to_copy),
            size(needed),
            files(same)
        );
        return Ok((
            std::iter::once(msg)
                .chain(other_size_line(&other, false))
                .chain(space_said)
                .chain(left_out_said)
                .collect::<Vec<_>>()
                .join(" "),
            0,
        ));
    }

    // Each folder's files go into a folder of the restore's own beside them: a file reaches its
    // real name only once it is whole there. Small folders share a batch, so a restore of many
    // does not wait on the phone for each.
    let batches = plan_batches(&jobs);
    let dirs: Vec<&str> = batches.iter().flatten().map(|p| p.dir).collect();
    let temps = temp_folders(&dirs);
    // Listed before anything is pushed, so the next restore removes what this one leaves.
    let pending = Temps::start(device, backup_root(folder), temps.clone());
    // A folder the phone would not make (a read-only SD card) is named, and its files are not
    // sent. When the phone does not say, each push is still checked on the phone.
    let unmade = match hold_phone(device) {
        None => make_folders(device, &temps),
        // Stop skips the folders.
        Some(JobError::Stopped) => HashSet::new(),
        // Another phone after a pause: do not make folders on it.
        Some(JobError::AnotherPhone) => return Err(JobError::AnotherPhone.into()),
        Some(_) => return Err(DISCONNECTED_RESTORE.into()),
    };
    let mut not_made: BTreeMap<&str, usize> = BTreeMap::new();

    // Plain copies of sealed files and of files whose path is too long for adb.exe.
    let mut scratch = Scratch::new().ok();
    // Each file is opened never through a link or junction, even one swapped in after the
    // backup was listed.
    let inside = Inside::new(backup_root(folder));
    let mut tried: Vec<&Job> = Vec::new();
    let (mut copied, mut broken) = (0, Vec::new());
    // The storages files reached, so each is rescanned for the Gallery.
    let mut reached = BTreeSet::new();
    // Files found on the phone only just before their push or their move into place, and
    // files moved by a line whose answer was cut short: they may or may not be there.
    let (mut late, mut unchecked): (Vec<&Job>, Vec<&Job>) = (Vec::new(), Vec::new());
    // Files in a folder the phone would not let the restore look into.
    let mut hidden: Vec<&Job> = Vec::new();
    // Files whose copy on this computer changed since the backup.
    let mut changed: Vec<&Job> = Vec::new();
    // Whether the phone can hash files, asked once before the first batch: a phone without
    // sha256sum cannot check the copies, so no sum is made for them.
    let can_hash = (pick.check_after_restore && !batches.is_empty()).then(|| device.can_hash());
    let check_after = can_hash == Some(true);
    let mut temps = temps.iter();
    for parts in batches {
        report(Msg::Progress {
            done: tried.len(),
            total: to_copy,
            now: parts.first().map_or("", |p| p.dir).to_string(),
        });
        if let Some(why) = hold_phone(device) {
            if why != JobError::Stopped {
                report(Msg::Progress {
                    done: tried.len(),
                    total: to_copy,
                    now: String::new(),
                });
                return Err(if why == JobError::AnotherPhone {
                    why.into()
                } else {
                    DISCONNECTED_RESTORE.into()
                });
            }
            break;
        }
        // Each file with the folder of the restore's own it goes through, by its phone path.
        let mut through: HashMap<&str, &str> = HashMap::new();
        let mut batch: Vec<&Job> = Vec::new();
        let mut made: Vec<String> = Vec::new();
        for (part, temp) in parts.into_iter().zip(temps.by_ref()) {
            if unmade.contains(temp) {
                *not_made.entry(part.dir).or_default() += part.jobs.len();
                continue;
            }
            made.push(temp.clone());
            through.extend(part.jobs.iter().map(|j| (j.remote.as_str(), temp.as_str())));
            batch.extend(part.jobs);
        }
        if batch.is_empty() {
            continue;
        }
        let temp_of = |job: &Job| {
            through
                .get(job.remote.as_str())
                .copied()
                .unwrap_or_default()
        };
        let copy_at = |job: &Job| format!("{}/{}", temp_of(job), phone_name(&job.remote));
        // The list read before may have missed a folder the phone would not show; a file
        // there now is never replaced. When the phone cannot say, the batch is not sent.
        let there = present(device, batch.iter().map(|j| j.remote.as_str()));
        if stopped() {
            break;
        }
        let Some(there) = there else {
            // An unplugged phone stops the restore here, not after every batch fails in turn.
            if !device.connected() {
                break;
            }
            broken.extend(batch);
            continue;
        };
        // A file the phone cannot say is there may be: it is never sent.
        let (unsure, batch): (Vec<&Job>, Vec<&Job>) = batch
            .iter()
            .partition(|j| there.unknown.contains(&j.remote));
        hidden.extend(unsure);
        let (now_there, batch): (Vec<&Job>, Vec<&Job>) = batch
            .into_iter()
            .partition(|j| there.there.contains(&j.remote));
        late.extend(now_there);
        // A file that no longer holds what the backup saved is never sent.
        let Some((rotted, batch)) = changed_since_backup(batch, &want, &stopped) else {
            break;
        };
        tried.extend(&rotted);
        changed.extend(rotted);
        if batch.is_empty() {
            continue;
        }
        tried.extend(&batch);
        // The direct way sends each file straight from the backup, opened if sealed and hashed
        // as it goes. What it did not take goes by `adb push`, through a plain copy where
        // adb.exe needs one; a file that cannot be opened is not sent and counts as failed.
        let at: Vec<String> = batch.iter().map(|j| copy_at(j)).collect();
        let direct = send_direct(device, &inside, &batch, &at, check_after, &want);
        let (mut sending, mut sent_sums) = (direct.sent, direct.sums);
        let left = direct.left.chunk_by(|a, b| temp_of(a) == temp_of(b));
        for (n, push) in left.flat_map(plan_pushes).enumerate() {
            // Stop or an unplug ends the pushes here, before more plain copies are made.
            if n > 0 && (stopped() || !device.connected()) {
                broken.extend(push);
                continue;
            }
            let into = scratch.as_mut().and_then(|s| s.batch().ok());
            let (mut sources, mut pushing) = (Vec::new(), Vec::new());
            for job in push {
                // adb.exe opens what it pushes by path, so the folders on its way are looked
                // at again just before: one may have become a link since the backup was listed.
                if !no_link_below(inside.root(), &job.local) {
                    broken.push(job);
                    continue;
                }
                let name = plain_path(&job.local);
                let name = name.file_name().unwrap_or_default().to_string_lossy();
                let local = &job.local;
                match Scratch::pushable(
                    local,
                    &name,
                    job.mtime,
                    into.as_deref(),
                    check_after,
                    &stopped,
                ) {
                    Ok((src, copy_sum)) => {
                        // The SHA-256 of the bytes sent: the plain copy's, the sum the file was
                        // just checked against, or else the file's own.
                        if check_after {
                            let sum = copy_sum.or_else(|| want.get(local).cloned()).or_else(|| {
                                plain_sha256_until(&src, &stopped).ok().map(|h| hex(&h))
                            });
                            sent_sums.push(sum);
                        }
                        sources.push(src);
                        pushing.push(job);
                    }
                    Err(_) => broken.push(job),
                }
            }
            // Stop may have cut their copies or their sums short: nothing more is pushed.
            if stopped() {
                pushing.clear();
            }
            if let Some(first) = pushing.first() {
                let to = match alone(first) {
                    true => copy_at(first),
                    false => format!("{}/", temp_of(first)),
                };
                let _ = device.push(&sources, &to);
            }
            // The plain copies are on the phone now. Each push's go before the next is made,
            // so a big restore never fills the computer's drive.
            if let Some(dir) = into {
                let _ = fs::remove_dir_all(dir);
            }
            sending.extend(pushing);
        }
        if sending.is_empty() {
            continue;
        }
        // The phone hashes what arrived; a copy whose bytes are not those sent stays in the
        // temp folder and goes with it. A phone without sha256sum is left to the size check.
        if check_after {
            let at: Vec<String> = sending.iter().map(|j| copy_at(j)).collect();
            let paths: Vec<&str> = at.iter().map(String::as_str).collect();
            let said = hash_copies(device, &paths);
            let bad = differ_on_phone(&said, &paths, &sent_sums);
            let (wrong, right): (Vec<_>, Vec<_>) = sending
                .into_iter()
                .enumerate()
                .partition(|(i, _)| bad.contains(i));
            broken.extend(wrong.into_iter().map(|(_, j)| j));
            sending = right.into_iter().map(|(_, j)| j).collect();
        }
        let copies: Vec<Copy> = sending
            .iter()
            .map(|j| Copy {
                at: copy_at(j),
                size: j.size,
            })
            .collect();
        let done = publish(device, &copies);
        // A wrong size means the copy broke off (Stop or a pulled cable): it stays in its temp
        // folder and goes with it, before the next batch, so broken copies never wait on the
        // phone for the rest of the restore. The folders stay listed until the end, in case.
        remove_folders(device, &made);
        for (i, job) in sending.into_iter().enumerate() {
            if done.moved.contains(&i) {
                copied += 1;
                reached.insert(storage_of(&job.remote));
            } else if done.had.contains(&i) {
                late.push(job);
            } else if done.unanswered.contains(&i) {
                unchecked.push(job);
            } else {
                broken.push(job);
            }
        }
    }
    drop(scratch);
    let (left_on_phone, listed) = pending.finish(device);
    report(Msg::Progress {
        done: tried.len(),
        total: to_copy,
        now: String::new(),
    });

    // Android 10+ rescans on request so the Gallery shows the files; older phones do it on restart.
    let sdk: u32 = device
        .shell_each("getprop", &["ro.build.version.sdk"])
        .out
        .trim()
        .parse()
        .unwrap_or(0);
    let rescanned = sdk >= 29 && rescan(device, &reached);

    if stopped() {
        return Err(format!(
            "You stopped the restore. {} {} copied back and stay on the phone.",
            files(copied),
            were(copied)
        ));
    }
    if !device.connected() {
        return Err(DISCONNECTED_RESTORE.into());
    }
    let skipped: Vec<&Job> = already.iter().chain(late).collect();
    let (same, other) = same_size(device, &skipped);
    let mut msg = format!(
        "Copied {} back to the phone. {} {} already there.",
        files(copied),
        files(same),
        were(same)
    );
    if let Some(line) = other_size_line(&other, true) {
        msg += " ";
        msg += &line;
    }
    let example = |list: &[&Job]| {
        list.iter()
            .take(3)
            .map(|j| j.remote.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if !broken.is_empty() {
        msg += &format!(
            " {} could not be copied, for example {}. Restore again to retry.",
            files(broken.len()),
            example(&broken)
        );
    }
    if !changed.is_empty() {
        msg += &format!(
            " {} changed on this computer since the backup and {} not put back, for example {}. Run Verify on this backup to see which.",
            files(changed.len()),
            were(changed.len()),
            example(&changed)
        );
    }
    if !unchecked.is_empty() {
        msg += &format!(
            " {} could not be checked on the phone, for example {}. Restore again to make sure they are there.",
            files(unchecked.len()),
            example(&unchecked)
        );
    }
    if !not_made.is_empty() {
        msg += " ";
        msg += &not_made_line(&not_made);
    }
    if !hidden.is_empty() {
        msg += &format!(
            " {} {} not copied because the phone would not show whether {} already there, for example {}.",
            files(hidden.len()),
            were(hidden.len()),
            if hidden.len() == 1 {
                "it is"
            } else {
                "they are"
            },
            example(&hidden)
        );
    }
    if !left_on_phone.is_empty() {
        let (n, them) = match left_on_phone.len() {
            1 => ("1 temporary folder".to_string(), "it"),
            n => (format!("{} temporary folders", count(n)), "them"),
        };
        msg += &format!(
            " {n} that a restore made could not be removed from the phone, for example {}.",
            left_on_phone[0]
        );
        msg += &match listed {
            true => format!(" The next restore to this phone removes {them}."),
            // Without the list in the backup folder, no later restore knows of them.
            false => format!(
                " This computer could not note {them} in the backup folder, so delete {them} with the phone's Files app."
            ),
        };
    }
    if copied > 0 && can_hash == Some(false) {
        msg += " This phone cannot make checksums, so the copies were checked by size only.";
    }
    if copied > 0 && !rescanned {
        msg += " Restart the phone so the Gallery shows the restored photos.";
    } else if reached.iter().any(|r| r != "/sdcard") {
        msg += " If the photos on the SD card do not show in the Gallery, restart the phone.";
    }
    for line in space_said.into_iter().chain(left_out_said) {
        msg += " ";
        msg += &line;
    }
    Ok((
        msg,
        broken.len()
            + changed.len()
            + unchecked.len()
            + hidden.len()
            + not_made.values().sum::<usize>()
            + not_put_back(&scan, &left_out)
            + left_on_phone.len(),
    ))
}

/// How many files the backup holds that a restore leaves out, each one said by
/// `left_out_lines`: a restore that skipped any of them did not finish without errors.
fn not_put_back(scan: &Scan, left_out: &[&Job]) -> usize {
    let held = |list: &[(String, usize)]| list.iter().map(|(_, n)| n).sum::<usize>();
    left_out.len()
        + scan
            .left
            .iter()
            .filter(|l| !matches!(l.why, Why::NoSize | Why::Same))
            .count()
        + scan.leftovers.len()
        + scan.unreadable
        + scan.links
        + held(&scan.missing)
        + held(&scan.unplaced)
}

/// Of `skipped`, files the phone has under the same name: how many have the backup's size, and
/// those of another size, which a restore never replaces either. A file whose size the phone did
/// not give counts as the same.
fn same_size<'a>(device: &dyn Device, skipped: &[&'a Job]) -> (usize, Vec<&'a Job>) {
    if skipped.is_empty() {
        return (0, Vec::new());
    }
    let paths: Vec<&str> = skipped.iter().map(|j| j.remote.as_str()).collect();
    split_by_size(skipped, &device.shell_each("stat -c '%s %n'", &paths).out)
}

/// `same_size` from what `stat -c '%s %n'` printed for the skipped files.
fn split_by_size<'a>(skipped: &[&'a Job], stat: &str) -> (usize, Vec<&'a Job>) {
    let sizes = super::stat_sizes(stat);
    let other: Vec<&Job> = skipped
        .iter()
        .filter(|j| sizes.get(j.remote.as_str()).is_some_and(|n| *n != j.size))
        .copied()
        .collect();
    (skipped.len() - other.len(), other)
}

/// The line for files left alone because the phone has another file of that name, or None.
/// `done` after the restore, else for a check.
fn other_size_line(other: &[&Job], done: bool) -> Option<String> {
    let n = other.len();
    let (has, copy) = match n {
        0 => return None,
        1 => ("has", "copy"),
        _ => ("have", "copies"),
    };
    let put = match (done, n) {
        (true, 1) => "was not put back",
        (true, _) => "were not put back",
        (false, _) => "will not be put back",
    };
    let examples: Vec<&str> = other.iter().take(3).map(|j| j.remote.as_str()).collect();
    Some(format!(
        "{} on the phone {has} the same name as one in the backup but a different size, so the backup's {copy} {put}, for example {}.",
        files(n),
        examples.join(", ")
    ))
}

/// The start of the line a restore gives for a storage whose free space the phone did not say.
/// A restore then copies nothing unless the user said to go on.
pub const SPACE_UNKNOWN: &str = "The phone did not say how much space is free on";

/// The start of the line a restore of an older version gives for each record of the versions
/// it is made from that was changed since it was signed.
const RECORD_CHANGED: &str = "The record of the version from";

/// Said by a check whose backup has lists changed since they were signed.
const CHANGED_ASKS: &str =
    "You will be asked whether to go on before anything is copied to the phone.";

/// The error of a restore whose backup has lists changed since they were signed, when the user
/// was not asked yet.
const CHANGED_STOPS: &str = "Nothing was copied. Restore again to choose whether to go on, if you trust this backup's files, or cancel.";

/// The lines of `said`, what a restore or its check said, about lists of the backup changed
/// since they were signed: a restore asks before it goes on despite them.
pub fn changed_list_lines(said: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in said.lines() {
        let line = line.trim().to_string();
        if (line.starts_with(SUMS_CHANGED) || line.starts_with(RECORD_CHANGED))
            && !out.contains(&line)
        {
            out.push(line);
        }
    }
    out
}

/// The free space of the phone storage `root`, from `stat -f` or, on a phone without it, from
/// `df -k`. None when neither says.
fn free_space(device: &dyn Device, root: &str) -> Option<u64> {
    let stat = device
        .shell(&format!("stat -f -c '%a %S' {}", sh_quote(root)))
        .unwrap_or_default();
    let df = || {
        device
            .shell(&format!("df -k {}", sh_quote(root)))
            .unwrap_or_default()
    };
    free_from_stat(&stat).or_else(|| free_from_df(&df()))
}

/// Free bytes from what `stat -f -c '%a %S'` printed: free blocks and the block size.
fn free_from_stat(stat: &str) -> Option<u64> {
    let (blocks, block) = stat.trim().split_once(' ')?;
    blocks
        .parse::<u64>()
        .ok()?
        .checked_mul(block.trim().parse().ok()?)
}

/// Free bytes from what `df -k` printed: its header, then the storage's line, whose free
/// kilobytes stand just before the use percentage.
fn free_from_df(df: &str) -> Option<u64> {
    let mut lines = df.lines().map(str::trim).filter(|l| !l.is_empty());
    if !lines.next()?.starts_with("Filesystem") {
        return None;
    }
    let fields: Vec<&str> = lines.next_back()?.split_whitespace().collect();
    let used = fields.iter().position(|f| {
        f.strip_suffix('%')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })?;
    let kb: u64 = fields.get(used.checked_sub(1)?)?.parse().ok()?;
    kb.checked_mul(1024)
}

/// Err when `place` ("the phone" or "the SD card"), with `free` bytes, has no room for `needed`.
fn room(place: &str, needed: u64, free: u64) -> Result<(), String> {
    // 200 MB spare so the phone itself is not left with full storage.
    if needed + 200_000_000 > free {
        return Err(format!(
            "Not enough space on {place}: the restore needs {}, but only {} is free. Free up space on {place} first.",
            size(needed),
            size(free)
        ));
    }
    Ok(())
}

/// What a restore says about the storages whose free space the phone did not say (`unknown`,
/// one [`SPACE_UNKNOWN`] line each). A check says the restore will ask first; a restore the user
/// did not let go on stops before anything is copied.
fn space_lines(unknown: Vec<String>, check: bool, go_on: bool) -> Result<Vec<String>, String> {
    if unknown.is_empty() {
        return Ok(unknown);
    }
    let after = match (check, go_on) {
        (true, _) => "You will be asked before anything is copied.",
        (false, true) => "It went ahead as you chose.",
        (false, false) => {
            return Err(format!(
                "{} Nothing was copied. Make sure there is room, then restore again and choose to go on.",
                unknown.join(" ")
            ));
        }
    };
    Ok(unknown
        .into_iter()
        .map(|line| format!("{line} {after}"))
        .collect())
}

/// The error of a restore when the phone did not say which storages it has.
const NO_STORAGES: &str = "The phone did not say which storages it has, so nothing was copied. Unlock the phone, then restore again.";

const DISCONNECTED_RESTORE: &str = "The phone was disconnected. Files copied so far stay on the phone; plug it back in and restore again to continue.";

/// The error of a restore when the phone did not finish the list of the files it has.
const NOT_LISTED: &str =
    "The phone could not list its files, so nothing was copied. Unlock the phone, then try again.";

/// Starts the last line of the phone's file list, with `find`'s exit code after it.
const LISTED: &str = "__pb_end=";

/// The files in what `find <root>/ -type f 2>&1; echo __pb_end=$?` printed, or None when the
/// list was cut short or a folder could not be read. Android keeping an app's private folder
/// shut does not count: nothing is restored there.
fn phone_files(said: &str) -> Option<impl Iterator<Item = &str>> {
    // The end line comes last; a file's name may hold its text too.
    let (list, code) = said.trim_end().rsplit_once(LISTED)?;
    if !(list.is_empty() || list.ends_with('\n')) {
        return None;
    }
    let code: i32 = code.trim().parse().ok()?;
    let lines = list.lines().map(|l| l.trim_end_matches('\r'));
    let errors: Vec<&str> = lines.clone().filter(|l| l.starts_with("find:")).collect();
    let fine = match code {
        0 => errors.is_empty(),
        _ => !errors.is_empty() && errors.iter().all(|l| app_folder_denied(l)),
    };
    fine.then(|| lines.filter(|l| !l.is_empty() && !l.starts_with("find:")))
}

/// The error of `scan` for a folder with no saved files.
const NO_FILES: &str = "This folder has no saved files.";

/// The line for files not sent because the phone would not make their folders: each folder
/// with how many files were meant for it.
fn not_made_line(folders: &BTreeMap<&str, usize>) -> String {
    let n = folders.values().sum();
    let first = folders.keys().next().copied().unwrap_or_default();
    let which = match folders.len() {
        1 => format!("the folder {first}"),
        k => format!("{} folders for them, for example {first}", count(k)),
    };
    format!(
        "{} could not be copied because the phone could not make {which}. Check that the phone or its SD card can be written to.",
        files(n)
    )
}

/// What the phone said about some paths: which exist now, and which it could not say, as a
/// folder on the way is one the shell may not look into.
#[derive(Debug, Default, PartialEq)]
struct Present {
    there: HashSet<String>,
    unknown: HashSet<String>,
}

/// What the phone says about `remotes` now, or None when it did not answer in full. Asked in
/// lines short enough for any phone.
fn present<'a>(device: &dyn Device, remotes: impl Iterator<Item = &'a str>) -> Option<Present> {
    let remotes: Vec<&str> = remotes.collect();
    let mut out = Present::default();
    for part in batches(&present_line(&[]), &remotes, LINE) {
        let said = parse_present(&device.shell(&present_line(part)).unwrap_or_default())?;
        out.there.extend(said.there);
        out.unknown.extend(said.unknown);
    }
    Some(out)
}

/// The shell line that prints `Y <path>` for each of `remotes` there (a link that leads
/// nowhere too), `? <path>` for each the phone cannot say, as the nearest folder on its way
/// that exists cannot be looked into, then `END`.
fn present_line(remotes: &[&str]) -> String {
    let quoted: Vec<String> = remotes.iter().map(|r| sh_quote(r)).collect();
    format!(
        r#"for f in {}; do if [ -e "$f" ] || [ -L "$f" ]; then echo "Y $f"; else d="${{f%/*}}"; while [ -n "$d" ] && ! [ -e "$d" ]; do d="${{d%/*}}"; done; [ -x "${{d:-/}}" ] || echo "? $f"; fi; done; echo {END}"#,
        quoted.join(" ")
    )
}

/// Reads what `present_line` printed; None when its last line is missing, as the check was
/// then cut short and could miss a file.
fn parse_present(out: &str) -> Option<Present> {
    let mut lines: Vec<&str> = out.lines().map(|l| l.trim_end_matches('\r')).collect();
    if lines.pop() != Some(END) {
        return None;
    }
    let mut said = Present::default();
    for line in lines {
        if let Some(path) = line.strip_prefix("Y ") {
            said.there.insert(path.to_string());
        } else if let Some(path) = line.strip_prefix("? ") {
            said.unknown.insert(path.to_string());
        }
    }
    Some(said)
}

const END: &str = "phone-backup-checked";

/// Restores photos and files first, then apps, then contacts, calls, calendar and messages, from
/// one backup folder. With `check`, changes nothing on the phone and says what a restore would
/// do; otherwise saves the restore report in the backup folder. `phone` names the phone in that
/// report. Also returns how many files and apps failed.
/// `version` restores the backup as it was right after that run; None restores the latest.
/// Apps always come from the latest: an app's older installer is rarely wanted back.
#[allow(clippy::too_many_arguments)]
pub fn restore_version(
    device: &dyn Device,
    phone: &str,
    folder: &Path,
    pick: Pick,
    only: Option<&HashSet<PathBuf>>,
    version: Option<&str>,
    check: bool,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    let (mut said, failed) = restore_in(
        (device, phone),
        folder,
        pick,
        only,
        version,
        false,
        check,
        report,
    )?;
    // Only a restore to the phone itself: a transfer never hands one phone's ID to another.
    if !check && let Some(line) = tag::give_back(device, phone, backup_root(folder)) {
        said = format!("{said}\n{line}");
    }
    Ok((said, failed))
}

/// `restore` for phone (device, name); with `apps_too`, `only` limits the apps as well as the
/// files. A backup with no files or no apps saved goes on to the next step: a phone move with
/// apps picked still moves contacts from a phone that had no apps of its own.
#[allow(clippy::too_many_arguments)]
pub(crate) fn restore_in(
    (device, phone): (&dyn Device, &str),
    folder: &Path,
    pick: Pick,
    only: Option<&HashSet<PathBuf>>,
    version: Option<&str>,
    apps_too: bool,
    check: bool,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    let (mut said, mut failed) = (Vec::new(), 0);
    let root = backup_root(folder);
    if !check {
        said.extend(stale_staging_note(&remove_stale_staging(root)));
    }
    // Fail closed: lists changed since they were signed stop the restore before anything is
    // copied, until the user, asked, chooses to go on (the same choice as for unknown space).
    let (mut changed, history_err): (Vec<String>, Option<String>) = match version {
        Some(n) => match try_changed_records(root, n) {
            Ok(titles) => (
                titles
                    .into_iter()
                    .map(|title| format!("{RECORD_CHANGED} {title} was changed since Phone Backup last saved it, so the checksums it lists for older copies cannot be trusted."))
                    .collect(),
                None,
            ),
            Err(e) => (Vec::new(), Some(e.to_string())),
        },
        None => (Vec::new(), None),
    };
    if (pick.files || pick.apps) && sums_changed(root) {
        changed.insert(0, SUMS_CHANGED.to_string());
    }
    let asks = !changed.is_empty() && (pick.files || pick.apps) && !pick.space_unknown_ok;
    if asks && check {
        changed.push(CHANGED_ASKS.into());
    }
    let stop = (asks && !check).then(|| CHANGED_STOPS.to_string());
    said.extend(changed);
    if let Some(e) = &history_err
        && stop.is_some()
    {
        said.push(e.clone());
    }
    let mut keep = |(m, n)| {
        said.push(m);
        failed += n;
    };
    // The history is read once for the whole restore. A version a later backup removed stops
    // it: it must not quietly become the latest.
    let found = version.map(|name| as_of(root, name)).transpose();
    let mut result = match stop {
        Some(e) => Err(e),
        None => match (&found, &history_err) {
            (_, Some(e)) => Err(e.clone()),
            (Err(e), _) => Err(e.clone()),
            (Ok(_), _) => Ok(()),
        },
    };
    let version = found.ok().flatten();
    let version = version.as_ref();
    // The parts are told apart as they end, so a restore stopped later shows what came back.
    let back = |part: Part, done: (String, usize)| {
        if !check {
            report(Msg::Back(part, done.1 == 0));
        }
        done
    };
    if !check && result.is_ok() {
        report(Msg::Onto);
    }
    if pick.files && result.is_ok() {
        result = restore_files_as(device, folder, only, version, check, &pick, report)
            .or_else(|e| none_saved("Files", e))
            .map(|done| back(Part::Files, done))
            .map(&mut keep);
    }
    if pick.apps && result.is_ok() {
        let apps_only = only.filter(|_| apps_too);
        result = restore_apps(device, root, apps_only, check, report)
            .or_else(|e| none_saved("Apps", e))
            .map(|done| back(Part::Apps, done))
            .map(&mut keep);
    }
    if pick.data && result.is_ok() {
        result = restore_personal((device, phone), root, pick.personal, version, check, report)
            .map(&mut keep);
    }
    let mut result = match result {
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
        let (Ok((text, _)) | Err(text)) = &mut result;
        if let Err(e) = save_report(
            &root.at(&BackupRel::fixed(RESTORE_REPORT)),
            &format!("Restore to {phone}"),
            text,
        ) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&report_lost(RESTORE_REPORT, "restore", &e));
        }
    }
    result
}

/// A line for `what` when `e` says the backup has none saved, else `e` itself.
fn none_saved(what: &str, e: String) -> Result<(String, usize), String> {
    if e.starts_with(NO_FILES) || e.starts_with(NO_APPS) {
        Ok((format!("{what}: none saved in this backup."), 0))
    } else {
        Err(e)
    }
}

#[cfg(test)]
mod tests {
    use super::super::SwapIdentity;
    use super::*;
    use crate::backup::sha256;

    fn listed(said: &str) -> Option<Vec<&str>> {
        phone_files(said).map(Iterator::collect)
    }

    /// A phone whose identity a test can swap, and which records `mkdir -p`.
    struct MkPhone {
        identity: SwapIdentity,
        made: std::sync::Mutex<Vec<String>>,
    }

    impl MkPhone {
        fn new() -> Self {
            Self {
                identity: SwapIdentity::new(),
                made: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl Device for MkPhone {
        fn serial(&self) -> &str {
            &self.identity.serial
        }
        fn id(&self) -> String {
            self.identity.id.lock().unwrap().clone()
        }
        fn android_id(&self) -> Option<String> {
            self.identity.android_id.lock().unwrap().clone()
        }
        fn tag(&self) -> Result<Option<String>, String> {
            Ok(self.identity.tag.lock().unwrap().clone())
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            if line == STORAGES {
                return Ok("emulated\n__pb_end=0\n".into());
            }
            if line.contains("find ") {
                return Ok("__pb_end=0\n".into());
            }
            if line.contains("stat -f") {
                return Ok("100000 4096\n".into());
            }
            Ok(String::new())
        }
        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            if line.contains("mkdir -p") {
                self.made.lock().unwrap().push(line.to_string());
            }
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
    fn pause_then_swap_does_not_make_folders_on_the_other_phone() {
        let dir = backup(&["files/DCIM/a.jpg"]);
        let phone = MkPhone::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        cancel.pause(true);
        phone.identity.swap();
        cancel.pause(false);
        let pick = Pick {
            check_before_restore: false,
            check_after_restore: false,
            ..Pick::default()
        };
        let err = restore_files_as(&phone, dir.path(), None, None, false, &pick, &|_| {})
            .expect_err("the restore wrote to the other phone");
        assert!(phone.made.lock().unwrap().is_empty(), "{err}");
        assert_eq!(err, JobError::AnotherPhone.to_string());
    }

    #[test]
    fn a_whole_phone_listing_gives_its_files() {
        let said = "/sdcard/a.jpg\r\n/sdcard/DCIM/b.jpg\n__pb_end=0\n";
        assert_eq!(
            listed(said),
            Some(vec!["/sdcard/a.jpg", "/sdcard/DCIM/b.jpg"])
        );
        assert_eq!(listed("__pb_end=0\n"), Some(vec![]));
    }

    #[test]
    fn app_folders_android_keeps_shut_do_not_fail_the_listing() {
        let said = "/sdcard/a.jpg\nfind: '/sdcard/Android/data': Permission denied\nfind: '/sdcard/Android/obb': Permission denied\n__pb_end=1\n";
        assert_eq!(listed(said), Some(vec!["/sdcard/a.jpg"]));
    }

    #[test]
    fn a_failed_or_cut_phone_listing_gives_nothing() {
        // Another folder refused.
        let refused = "/sdcard/a.jpg\nfind: '/sdcard/Music': Permission denied\n__pb_end=1\n";
        assert_eq!(listed(refused), None);
        // A failure that printed nothing.
        assert_eq!(listed("/sdcard/a.jpg\n__pb_end=1\n"), None);
        // Cut short: no end line, or one cut in half.
        assert_eq!(listed("/sdcard/a.jpg\n/sdcard/b"), None);
        assert_eq!(listed("/sdcard/a.jpg\n__pb_en"), None);
        assert_eq!(listed("/sdcard/a.jpg\n__pb_end="), None);
        // An error with a code of 0 is not trusted either.
        assert_eq!(listed("find: '/sdcard/x': I/O error\n__pb_end=0\n"), None);
    }

    #[test]
    fn a_file_named_like_the_end_line_is_not_taken_for_it() {
        let said = "/sdcard/x__pb_end=0\n";
        assert_eq!(listed(said), None);
        let said = "/sdcard/x__pb_end=0\n__pb_end=0\n";
        assert_eq!(listed(said), Some(vec!["/sdcard/x__pb_end=0"]));
    }

    fn backup(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for f in files {
            let p = dir.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "abc").unwrap();
        }
        dir
    }

    /// A phone in memory that records pushes and answers the shell lines a restore sends.
    #[derive(Default)]
    struct RestorePhone {
        pushed: std::sync::Mutex<Vec<PathBuf>>,
    }

    impl Device for RestorePhone {
        fn serial(&self) -> &str {
            "restore-test"
        }
        fn id(&self) -> String {
            "RESTOREPHONE".into()
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            Ok(if line == STORAGES {
                "emulated\n__pb_end=0\n".into()
            } else if line.contains("find ") {
                "__pb_end=0\n".into()
            } else if line.contains("stat -f") {
                "100000 4096\n".into()
            } else if line.contains(END) {
                format!("{END}\n")
            } else {
                String::new()
            })
        }
        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            Ok(if line.contains("phone-backup-done") {
                if line.contains("stat -c '%n|%s'") {
                    "OK:0\nOK:1\nphone-backup-done\n".into()
                } else {
                    "phone-backup-done\n".into()
                }
            } else {
                String::new()
            })
        }
        fn pull(&self, _: &[&str], _: &Path) {}
        fn push(&self, locals: &[PathBuf], _: &str) -> Result<(), String> {
            self.pushed.lock().unwrap().extend(locals.iter().cloned());
            Ok(())
        }
        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Err("not in this test".into())
        }
        fn connected(&self) -> bool {
            true
        }
    }

    #[test]
    fn an_existing_backup_with_other_folder_capitals_restores_and_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let new = root.join("files/Photos/new.jpg");
        let renamed = root.join("files/Photos/A_b.jpg");
        fs::create_dir_all(new.parent().unwrap()).unwrap();
        fs::write(&new, "new photo").unwrap();
        fs::write(&renamed, "renamed photo").unwrap();
        fs::write(
            root.join(CHECKSUMS),
            format!(
                "{}  files/photos/new.jpg\n{}  files/photos/A_b.jpg\n",
                sha256(&new).unwrap(),
                sha256(&renamed).unwrap()
            ),
        )
        .unwrap();
        fs::write(
            root.join(crate::backup::RENAMED),
            "files/photos/A_b.jpg\t/sdcard/photos/a:b.jpg\n",
        )
        .unwrap();
        if !crate::disk::ignores_case(root) {
            return;
        }

        let phone = RestorePhone::default();
        let pick = Pick {
            check_before_restore: true,
            check_after_restore: false,
            ..Pick::default()
        };
        let (said, failed) =
            restore_files_as(&phone, root, None, None, false, &pick, &|_| {}).unwrap();

        assert_eq!(failed, 0, "{said}");
        assert!(said.starts_with("Copied 2 files back"), "{said}");
        assert_eq!(phone.pushed.lock().unwrap().len(), 2);
        assert!(
            crate::backup::verify(root, &|_| {})
                .unwrap()
                .starts_with("All 2 ")
        );
    }

    #[test]
    fn an_ambiguous_folder_folded_rename_entry_is_left_unsafe() {
        let dir = backup(&["files/Photos/a_b.jpg"]);
        let root = dir.path();
        fs::write(
            root.join(crate::backup::RENAMED),
            "files/photos/a_b.jpg\t/sdcard/photos/a:b.jpg\nfiles/PHOTOS/a_b.jpg\t/sdcard/PHOTOS/a:b.jpg\n",
        )
        .unwrap();
        if !crate::disk::ignores_case(root) {
            return;
        }

        let scan = scan(root, None, None, false).unwrap();

        assert!(remotes(&scan.jobs).is_empty(), "{:?}", scan.jobs);
        assert_eq!(left_names(&scan, Why::Unsafe).len(), 1);
    }

    #[test]
    fn an_ambiguous_folded_checksum_entry_is_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let new = root.join("files/Photos/new.jpg");
        fs::create_dir_all(new.parent().unwrap()).unwrap();
        fs::write(&new, "new photo").unwrap();
        let sum = sha256(&new).unwrap();
        fs::write(
            root.join(CHECKSUMS),
            format!("{sum}  files/photos/new.jpg\n{sum}  files/PHOTOS/new.jpg\n"),
        )
        .unwrap();
        if !crate::disk::ignores_case(root) {
            return;
        }
        assert!(crate::backup::verify(root, &|_| {}).is_err());

        let phone = RestorePhone::default();
        let pick = Pick {
            check_before_restore: true,
            check_after_restore: false,
            ..Pick::default()
        };
        let (said, failed) =
            restore_files_as(&phone, root, None, None, false, &pick, &|_| {}).unwrap();

        assert!(failed > 0, "{said}");
        assert!(phone.pushed.lock().unwrap().is_empty());
        assert!(said.contains("no checksum"), "{said}");
    }

    #[test]
    fn an_older_version_does_not_add_a_wrong_case_swap_twice() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        if !crate::disk::ignores_case(root) {
            return;
        }
        let a = root.join("files/DCIM/Camera/a.jpg");
        fs::create_dir_all(a.parent().unwrap()).unwrap();
        fs::write(&a, "old").unwrap();
        let rec = crate::library::Recorder::named(root, "r1", 1);
        rec.added(&a, 3);
        rec.finish();
        let rec = crate::library::Recorder::named(root, "r2", 2);
        rec.keep_old(&a).unwrap();
        fs::remove_file(&a).unwrap();
        fs::write(&a, "new").unwrap();
        rec.finish();
        let record = root.join("history/r2/run.json");
        let text = fs::read_to_string(&record).unwrap();
        fs::write(&record, text.replace("DCIM/Camera", "DCIM/camera")).unwrap();

        let first = as_of(root, "r1").unwrap();
        let scan = scan_as_of(root, None, Some(&first), None).unwrap();

        assert_eq!(remotes(&scan.jobs), ["/sdcard/DCIM/Camera/a.jpg"]);
        assert_eq!(fs::read_to_string(&scan.jobs[0].local).unwrap(), "old");
        assert!(left_names(&scan, Why::Twin).is_empty());
    }

    /// Gives the test file at `path` the time `secs` after 1_700_000_000 (after 1980, so FAT32
    /// and exFAT drives keep the distinct times instead of clamping them).
    fn set_test_time(path: &Path, secs: u64) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + secs))
            .unwrap();
    }

    fn put_at_time(dir: &tempfile::TempDir, rel: &str, bytes: &str, secs: u64) {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, bytes).unwrap();
        set_test_time(&p, secs);
    }

    fn remotes(jobs: &[Job]) -> Vec<&str> {
        jobs.iter().map(|j| j.remote.as_str()).collect()
    }

    fn left_names(scan: &Scan, why: Why) -> Vec<String> {
        scan.left
            .iter()
            .filter(|l| l.why == why)
            .map(|l| l.remote.clone())
            .collect()
    }

    /// A backup whose run r1 saved a.jpg and b.jpg, and whose run r2 found b.jpg gone from the
    /// phone and moved it into history.
    fn b_left_in_r2() -> tempfile::TempDir {
        let dir = backup(&["files/DCIM/a.jpg", "files/DCIM/b.jpg"]);
        let root = dir.path();
        let rec = crate::library::Recorder::named(root, "r1", 1);
        rec.added(&root.join("files/DCIM/a.jpg"), 3);
        rec.added(&root.join("files/DCIM/b.jpg"), 3);
        rec.finish();
        let rec = crate::library::Recorder::named(root, "r2", 2);
        rec.move_old(&root.join("files/DCIM/b.jpg")).unwrap();
        rec.finish();
        dir
    }

    #[test]
    fn an_old_version_of_a_file_deleted_from_latest_is_offered() {
        let dir = b_left_in_r2();

        let scan = scan_as_of(
            dir.path(),
            None,
            Some(&as_of(dir.path(), "r1").unwrap()),
            None,
        )
        .unwrap();

        assert_eq!(
            remotes(&scan.jobs),
            ["/sdcard/DCIM/a.jpg", "/sdcard/DCIM/b.jpg"]
        );
        assert_eq!(
            scan.jobs[1].local,
            dir.path().join("history/r2/files/DCIM/b.jpg")
        );
    }

    #[test]
    fn a_missing_history_copy_is_said_not_dropped() {
        let dir = b_left_in_r2();
        fs::remove_file(dir.path().join("history/r2/files/DCIM/b.jpg")).unwrap();

        let scan = scan_as_of(
            dir.path(),
            None,
            Some(&as_of(dir.path(), "r1").unwrap()),
            None,
        )
        .unwrap();

        assert_eq!(remotes(&scan.jobs), ["/sdcard/DCIM/a.jpg"]);
        assert_eq!(
            left_out_lines(&scan, &[]),
            [
                "1 file of that version is not put back because the older copy kept in the backup's history is missing, for example /sdcard/DCIM/b.jpg."
            ]
        );
    }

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
    fn a_sealed_copy_counts_as_a_duplicate_of_its_plain_twin() {
        let now = 2_000_000_000;
        let list = [
            (PathBuf::from("a/IMG.jpg"), 5, now),
            (PathBuf::from("b/IMG.jpg.pbenc"), 5, now),
        ];
        assert_eq!(flags(&list, now), [0, 2]);
    }

    #[test]
    fn folders_named_for_the_phones_own_storage_are_not_cards() {
        let dir = backup(&[
            "files/DCIM/a.jpg",
            "sdcard_emulated/0/Android/data/com.x/f",
            "sdcard_self/primary/DCIM/b.jpg",
        ]);

        let scan = scan(dir.path(), Some("emulated self"), None, false).unwrap();

        assert_eq!(remotes(&scan.jobs), ["/sdcard/DCIM/a.jpg"]);
        let mut unsafe_names = left_names(&scan, Why::Unsafe);
        unsafe_names.sort();
        assert_eq!(
            unsafe_names,
            [
                "/storage/emulated/0/Android/data/com.x/f",
                "/storage/self/primary/DCIM/b.jpg"
            ]
        );
    }

    #[test]
    fn maps_saved_files_to_phone_paths() {
        let dir = backup(&[
            "files/DCIM/Camera/a.jpg",
            "files/Android/data/com.x/f",
            "files/Android/media/com.x/m.jpg",
            "sdcard_1234-AB/Music/s.mp3",
            "sdcard_9999-ZZ/x",
            "apps/com.x/base.apk",
        ]);
        let (jobs, missing) = saved_files(dir.path(), Some("emulated self 1234-AB")).unwrap();
        assert_eq!(
            remotes(&jobs),
            [
                "/sdcard/Android/media/com.x/m.jpg",
                "/sdcard/DCIM/Camera/a.jpg",
                "/storage/1234-AB/Music/s.mp3"
            ]
        );
        assert_eq!(jobs[0].size, 3);
        // File times are read for the restore filter: each job has its own file's.
        for job in &jobs {
            assert_eq!(job.mtime, mtime_of(&job.local), "{}", job.remote);
        }
        assert!(jobs[0].mtime > 0);
        assert_eq!(missing, ["9999-ZZ"]);
    }

    #[test]
    fn sd_card_files_saved_over_file_transfer_go_to_the_phones_only_card() {
        let dir = backup(&["files/DCIM/a.jpg", "storage_SD card/DCIM/b.jpg"]);

        let (jobs, missing) = saved_files(dir.path(), Some("emulated self 1234-AB")).unwrap();

        assert_eq!(
            remotes(&jobs),
            ["/sdcard/DCIM/a.jpg", "/storage/1234-AB/DCIM/b.jpg"]
        );
        assert!(missing.is_empty());
    }

    #[test]
    fn sd_card_files_saved_over_file_transfer_are_named_when_the_phone_has_no_card() {
        let dir = backup(&["files/DCIM/a.jpg", "storage_SD card/DCIM/b.jpg"]);

        let scan = scan(dir.path(), Some("emulated self"), None, false).unwrap();

        assert_eq!(remotes(&scan.jobs), ["/sdcard/DCIM/a.jpg"]);
        assert_eq!(
            left_out_lines(&scan, &[]),
            [
                "This phone has no SD card, so the 1 file saved from SD card in File transfer mode cannot be restored."
            ]
        );
    }

    #[test]
    fn sd_card_files_saved_over_file_transfer_are_named_when_the_phone_has_two_cards() {
        let dir = backup(&["storage_SD card/DCIM/b.jpg"]);

        let scan = scan(
            dir.path(),
            Some("emulated self 1234-AB 5678-CD"),
            None,
            false,
        )
        .unwrap();

        assert!(scan.jobs.is_empty());
        assert_eq!(
            left_out_lines(&scan, &[]),
            [
                "This phone has more than one SD card, and File transfer mode does not say which one SD card was, so the 1 file saved from it cannot be restored."
            ]
        );
    }

    #[test]
    fn a_card_file_saved_both_ways_goes_back_once() {
        let dir = tempfile::tempdir().unwrap();
        put_at_time(&dir, "sdcard_1234-AB/DCIM/b.jpg", "bytes", 100);
        put_at_time(&dir, "storage_SD card/DCIM/b.jpg", "bytes", 100);

        let (jobs, _) = saved_files(dir.path(), Some("1234-AB")).unwrap();

        assert_eq!(remotes(&jobs), ["/storage/1234-AB/DCIM/b.jpg"]);
        assert!(jobs[0].local.starts_with(dir.path().join("sdcard_1234-AB")));
    }

    #[test]
    fn the_files_folder_itself_can_be_picked() {
        let dir = backup(&["files/DCIM/a.jpg", "sdcard_1234-AB/b.jpg"]);
        let (jobs, _) = saved_files(&dir.path().join("files"), Some("")).unwrap();
        assert_eq!(remotes(&jobs), ["/sdcard/DCIM/a.jpg"]);
    }

    #[test]
    fn the_picker_lists_files_of_every_card() {
        let dir = backup(&["files/a.jpg", "sdcard_9999-ZZ/x", "storage_SD card/y"]);
        assert_eq!(backup_files(dir.path(), None).unwrap().len(), 3);
    }

    #[test]
    fn a_folder_without_saved_files_says_so() {
        let dir = backup(&["apps/com.x/base.apk"]);
        assert!(
            saved_files(dir.path(), None)
                .err()
                .unwrap()
                .starts_with(NO_FILES)
        );
    }

    #[test]
    fn renamed_files_go_back_under_their_real_names() {
        let dir = backup(&["files/Docs/_CON.txt"]);
        fs::write(
            dir.path().join("renamed.txt"),
            "files/Docs/_CON.txt\t/sdcard/Docs/CON.txt\n",
        )
        .unwrap();
        let (jobs, _) = saved_files(dir.path(), None).unwrap();
        assert_eq!(remotes(&jobs), ["/sdcard/Docs/CON.txt"]);
        assert!(alone(&jobs[0]));
    }

    #[test]
    fn card_names_restore_real_names_including_numbered_ones() {
        let dir = backup(&[
            "storage_SD card/CardDocs/_CON.txt",
            "storage_SD card/CardDocs/_CON (2).txt",
            "storage_SD card/CardDocs/plain.txt",
        ]);
        fs::write(
            dir.path().join("card-names.txt"),
            "storage_SD card/CardDocs/_CON.txt\tstorage_SD card/CardDocs/CON.txt\n\
             storage_SD card/CardDocs/_CON (2).txt\tstorage_SD card/CardDocs/CON (2).txt\n",
        )
        .unwrap();

        let (jobs, missing) = saved_files(dir.path(), Some("emulated self 1234-AB")).unwrap();

        assert_eq!(
            remotes(&jobs),
            [
                "/storage/1234-AB/CardDocs/CON (2).txt",
                "/storage/1234-AB/CardDocs/CON.txt",
                "/storage/1234-AB/CardDocs/plain.txt",
            ]
        );
        assert_eq!(
            jobs[0].local,
            dir.path().join("storage_SD card/CardDocs/_CON (2).txt")
        );
        assert_eq!(
            jobs[1].local,
            dir.path().join("storage_SD card/CardDocs/_CON.txt")
        );
        assert!(missing.is_empty());
    }

    #[test]
    fn card_names_outside_the_card_are_named_unsafe() {
        let dir = backup(&[
            "storage_SD card/Docs/a.txt",
            "storage_SD card/Docs/b.txt",
            "storage_SD card/Docs/c.txt",
            "storage_SD card/Docs/d.txt",
            "storage_SD card/Docs/safe.txt",
        ]);
        fs::write(
            dir.path().join("card-names.txt"),
            concat!(
                "storage_SD card/Docs/a.txt\tstorage_SD card/../a.txt\n",
                "storage_SD card/Docs/b.txt\tstorage_Other/b.txt\n",
                "storage_SD card/Docs/c.txt\t/storage/1234-AB/Docs/c.txt\n",
                "storage_SD card/Docs/d.txt\tfiles/Docs/d.txt\n",
                "storage_SD card/Docs/safe.txt\tstorage_SD card/Docs/real.txt\n",
            ),
        )
        .unwrap();

        let scan = scan(dir.path(), Some("emulated self 1234-AB"), None, false).unwrap();

        assert_eq!(remotes(&scan.jobs), ["/storage/1234-AB/Docs/real.txt"]);
        assert_eq!(
            left_names(&scan, Why::Unsafe),
            [
                "/storage/1234-AB/../a.txt",
                "storage_Other/b.txt",
                "/storage/1234-AB/Docs/c.txt",
                "files/Docs/d.txt",
            ]
        );
    }

    #[test]
    fn card_names_do_not_rename_the_phones_own_storage() {
        let dir = backup(&["files/Docs/_CON.txt"]);
        fs::write(
            dir.path().join("card-names.txt"),
            "files/Docs/_CON.txt\tfiles/Docs/CON.txt\n",
        )
        .unwrap();

        let (jobs, _) = saved_files(dir.path(), None).unwrap();

        assert_eq!(remotes(&jobs), ["/sdcard/Docs/_CON.txt"]);
    }

    #[test]
    fn damaged_card_names_lines_are_left_out() {
        let dir = backup(&["storage_SD/_CON.txt"]);
        fs::write(
            dir.path().join("card-names.txt"),
            "not a line\nstorage_SD/_CON.txt\tstorage_SD/CON.txt\n",
        )
        .unwrap();

        let (jobs, _) = saved_files(dir.path(), None).unwrap();

        assert_eq!(remotes(&jobs), ["/storage/SD/CON.txt"]);
    }

    #[test]
    fn an_unreadable_card_names_list_stops_the_listing() {
        let dir = backup(&["storage_SD/_CON.txt"]);
        fs::write(dir.path().join("card-names.txt"), [0xff]).unwrap();

        let e = saved_files(dir.path(), None).unwrap_err();

        assert!(
            e.starts_with("Cannot read") && e.contains("card-names.txt"),
            "{e}"
        );
    }

    #[test]
    fn a_twin_in_capitals_after_a_card_names_real_name_is_named() {
        let dir = backup(&[
            "storage_SD card/Docs/_CON.txt",
            "storage_SD card/Docs/con.txt",
        ]);
        fs::write(
            dir.path().join("card-names.txt"),
            "storage_SD card/Docs/_CON.txt\tstorage_SD card/Docs/CON.txt\n",
        )
        .unwrap();

        let scan = scan(dir.path(), Some("emulated self 1234-AB"), None, false).unwrap();

        assert_eq!(remotes(&scan.jobs), ["/storage/1234-AB/Docs/CON.txt"]);
        assert_eq!(
            left_names(&scan, Why::Twin),
            ["/storage/1234-AB/Docs/con.txt"]
        );
        assert_eq!(
            name_lines(&[], &[], &left_names(&scan, Why::Twin), "not put back"),
            [
                "1 file is not put back because another file in the backup has the same name apart from capital letters, and the phone cannot keep both, for example /storage/1234-AB/Docs/con.txt."
            ]
        );
    }

    #[test]
    fn two_card_names_for_one_phone_file_use_the_same_rules() {
        let dir = backup(&[
            "storage_SD card/Docs/_CON.txt",
            "storage_Other/Docs/CON.txt",
        ]);
        fs::write(
            dir.path().join("storage_Other/Docs/CON.txt"),
            "another file",
        )
        .unwrap();
        fs::write(
            dir.path().join("card-names.txt"),
            "storage_SD card/Docs/_CON.txt\tstorage_SD card/Docs/CON.txt\n",
        )
        .unwrap();

        let scan = scan(dir.path(), Some("emulated self 1234-AB"), None, false).unwrap();

        assert_eq!(remotes(&scan.jobs), ["/storage/1234-AB/Docs/CON.txt"]);
        assert_eq!(
            left_names(&scan, Why::Same),
            ["/storage/1234-AB/Docs/CON.txt"]
        );
        assert_eq!(
            left_out_lines(&scan, &[]),
            [
                "1 file is not put back because another copy of the same file on the phone goes back instead, for example /storage/1234-AB/Docs/CON.txt."
            ]
        );
    }

    /// A backup whose run r1 saved `top/DCIM/a.jpg`, run r2 kept its old copy in history, and
    /// the whole `top` folder is gone from the latest copy. `files/keep.txt` stays in the latest.
    fn card_only_in_history(top: &str) -> tempfile::TempDir {
        let dir = backup(&["files/keep.txt", &format!("{top}/DCIM/a.jpg")]);
        let root = dir.path();
        let rec = crate::library::Recorder::named(root, "r1", 1);
        rec.added(&root.join("files/keep.txt"), 3);
        rec.added(&root.join(format!("{top}/DCIM/a.jpg")), 3);
        rec.finish();
        let rec = crate::library::Recorder::named(root, "r2", 2);
        rec.keep_old(&root.join(format!("{top}/DCIM/a.jpg")))
            .unwrap();
        rec.finish();
        fs::remove_dir_all(root.join(top)).unwrap();
        dir
    }

    /// A folder swapped for a link to one of the user's own: its files are none of the backup's.
    #[test]
    fn a_card_folder_that_became_a_link_adds_nothing_to_the_count_of_an_older_version() {
        let dir = card_only_in_history("sdcard_1234-AB");
        let mine = backup(&["b.jpg", "c.jpg"]);
        crate::disk::link_folder(mine.path(), &dir.path().join("sdcard_1234-AB"));
        let v = as_of(dir.path(), "r1").unwrap();

        let scan = scan_as_of(dir.path(), Some("emulated self"), Some(&v), None).unwrap();

        assert_eq!(scan.missing, [("1234-AB".to_string(), 1)]);
    }

    #[test]
    fn a_card_folder_only_in_history_is_shown_for_an_older_version() {
        for (top, card_path) in [
            ("sdcard_1234-AB", "/storage/1234-AB/DCIM/a.jpg"),
            ("storage_SD card", "/storage/SD card/DCIM/a.jpg"),
        ] {
            let dir = card_only_in_history(top);
            let first = as_of(dir.path(), "r1").unwrap();
            let old = dir.path().join("history/r2").join(top).join("DCIM/a.jpg");

            let latest = backup_files(dir.path(), None).unwrap();
            assert_eq!(latest.len(), 1, "{top}: latest");
            let shown = backup_files(dir.path(), Some("r1")).unwrap();
            assert_eq!(shown.len(), 2, "{top}: older picker list");
            assert!(
                shown.iter().any(|(p, ..)| p == &old),
                "{top}: older version did not show {old:?}: {shown:?}"
            );

            let scan = scan_as_of(dir.path(), None, Some(&first), None).unwrap();
            assert_eq!(
                remotes(&scan.jobs),
                ["/sdcard/keep.txt", card_path],
                "{top}: picker"
            );
        }
    }

    #[test]
    fn a_card_folder_only_in_history_follows_the_phones_cards() {
        let dir = card_only_in_history("sdcard_1234-AB");
        let first = as_of(dir.path(), "r1").unwrap();
        for (volumes, jobs, missing) in [
            (
                "emulated self 1234-AB",
                vec!["/sdcard/keep.txt", "/storage/1234-AB/DCIM/a.jpg"],
                vec![],
            ),
            (
                "emulated self",
                vec!["/sdcard/keep.txt"],
                vec![("1234-AB".to_string(), 1)],
            ),
            (
                "emulated self 1234-AB 5678-CD",
                vec!["/sdcard/keep.txt", "/storage/1234-AB/DCIM/a.jpg"],
                vec![],
            ),
        ] {
            let scan = scan_as_of(dir.path(), Some(volumes), Some(&first), None).unwrap();
            assert_eq!(remotes(&scan.jobs), jobs, "sdcard {volumes}");
            assert_eq!(scan.missing, missing, "sdcard {volumes}");
            if missing.is_empty() {
                assert!(left_out_lines(&scan, &[]).is_empty(), "sdcard {volumes}");
            } else {
                assert_eq!(
                    left_out_lines(&scan, &[]),
                    [
                        "This phone has no SD card named 1234-AB, so the 1 file saved from it cannot be restored."
                    ],
                    "sdcard {volumes}"
                );
            }
        }

        let dir = card_only_in_history("storage_SD card");
        let first = as_of(dir.path(), "r1").unwrap();
        for (volumes, jobs, unplaced, line) in [
            (
                "emulated self 1234-AB",
                vec!["/sdcard/keep.txt", "/storage/1234-AB/DCIM/a.jpg"],
                vec![],
                None,
            ),
            (
                "emulated self",
                vec!["/sdcard/keep.txt"],
                vec![("SD card".to_string(), 1)],
                Some(
                    "This phone has no SD card, so the 1 file saved from SD card in File transfer mode cannot be restored.",
                ),
            ),
            (
                "emulated self 1234-AB 5678-CD",
                vec!["/sdcard/keep.txt"],
                vec![("SD card".to_string(), 1)],
                Some(
                    "This phone has more than one SD card, and File transfer mode does not say which one SD card was, so the 1 file saved from it cannot be restored.",
                ),
            ),
        ] {
            let scan = scan_as_of(dir.path(), Some(volumes), Some(&first), None).unwrap();
            assert_eq!(remotes(&scan.jobs), jobs, "storage {volumes}");
            assert_eq!(scan.unplaced, unplaced, "storage {volumes}");
            match line {
                Some(line) => assert_eq!(left_out_lines(&scan, &[]), [line], "storage {volumes}"),
                None => assert!(left_out_lines(&scan, &[]).is_empty(), "storage {volumes}"),
            }
        }
    }

    #[test]
    fn names_that_differ_only_in_capitals_go_back_once_and_are_named() {
        // Saved on a computer that tells the two apart; the phone's storage does not.
        let dir = backup(&["files/DCIM/a.jpg", "files/DCIM/b.jpg"]);
        fs::write(
            dir.path().join("renamed.txt"),
            "files/DCIM/b.jpg\t/sdcard/DCIM/A.jpg\n",
        )
        .unwrap();

        let scan = scan(dir.path(), None, None, false).unwrap();

        assert_eq!(remotes(&scan.jobs), ["/sdcard/DCIM/a.jpg"]);
        let case_twins = left_names(&scan, Why::Twin);
        assert_eq!(case_twins, ["/sdcard/DCIM/A.jpg"]);
        assert_eq!(
            name_lines(&[], &[], &case_twins, "not put back"),
            [
                "1 file is not put back because another file in the backup has the same name apart from capital letters, and the phone cannot keep both, for example /sdcard/DCIM/A.jpg."
            ]
        );
    }

    #[test]
    fn a_file_saved_two_ways_goes_back_once_without_a_word() {
        // Once over adb and once in File transfer mode, from the phone's only SD card.
        let dir = backup(&["sdcard_1234-AB/Music/s.mp3", "storage_SD card/Music/s.mp3"]);

        let scan = scan(dir.path(), Some("emulated self 1234-AB"), None, false).unwrap();

        assert_eq!(remotes(&scan.jobs), ["/storage/1234-AB/Music/s.mp3"]);
        assert!(left_names(&scan, Why::Twin).is_empty());
        let (a, b) = pair(&dir, &scan);
        assert!(same_copies(dir.path(), &BTreeMap::new(), &a, &b));
    }

    #[test]
    fn the_later_copy_of_one_phone_file_goes_back_either_way_round() {
        for (sdcard, sdcard_time, storage, storage_time, expected) in [
            ("old", 100, "new", 200, "storage_SD card/DCIM/a.jpg"),
            ("new", 200, "old", 100, "sdcard_1234-AB/DCIM/a.jpg"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            put_at_time(&dir, "sdcard_1234-AB/DCIM/a.jpg", sdcard, sdcard_time);
            put_at_time(&dir, "storage_SD card/DCIM/a.jpg", storage, storage_time);

            let scan = scan(dir.path(), Some("emulated self 1234-AB"), None, false).unwrap();

            assert_eq!(remotes(&scan.jobs), ["/storage/1234-AB/DCIM/a.jpg"]);
            assert_eq!(scan.jobs[0].local, dir.path().join(expected));
            assert_eq!(
                left_names(&scan, Why::Same),
                ["/storage/1234-AB/DCIM/a.jpg"]
            );
            assert_eq!(left_out_lines(&scan, &[]).len(), 1);
        }
    }

    #[test]
    fn equal_times_keep_the_order_of_today_and_two_file_transfer_cards_sort() {
        let dir = tempfile::tempdir().unwrap();
        put_at_time(&dir, "sdcard_1234-AB/DCIM/a.jpg", "card", 100);
        put_at_time(&dir, "storage_SD card/DCIM/a.jpg", "card", 100);
        let found = scan(dir.path(), Some("emulated self 1234-AB"), None, false).unwrap();
        assert_eq!(
            found.jobs[0].local,
            dir.path().join("sdcard_1234-AB/DCIM/a.jpg")
        );

        let dir = tempfile::tempdir().unwrap();
        put_at_time(&dir, "storage_B card/DCIM/a.jpg", "old", 100);
        put_at_time(&dir, "storage_A card/DCIM/a.jpg", "new", 200);
        let found = scan(dir.path(), Some("emulated self 1234-AB"), None, false).unwrap();
        assert_eq!(
            found.jobs[0].local,
            dir.path().join("storage_A card/DCIM/a.jpg")
        );

        let dir = tempfile::tempdir().unwrap();
        put_at_time(&dir, "storage_B card/DCIM/a.jpg", "bee", 100);
        put_at_time(&dir, "storage_A card/DCIM/a.jpg", "ay", 100);
        let found = scan(dir.path(), Some("emulated self 1234-AB"), None, false).unwrap();
        assert_eq!(
            found.jobs[0].local,
            dir.path().join("storage_A card/DCIM/a.jpg")
        );
    }

    fn same_copies(root: &Path, sums: &BTreeMap<BackupRel, String>, a: &Job, b: &Job) -> bool {
        copies_same(root, &FoldedMap::new(root, sums), a, b)
    }

    #[test]
    fn copies_same_reads_plain_files_when_there_are_no_sums_and_times_are_equal() {
        let dir = tempfile::tempdir().unwrap();
        put_at_time(&dir, "sdcard_1234-AB/DCIM/a.jpg", "photo", 100);
        put_at_time(&dir, "storage_SD card/DCIM/a.jpg", "phot0", 100);
        let a = job_from(
            &dir,
            "sdcard_1234-AB/DCIM/a.jpg",
            "/storage/1234-AB/DCIM/a.jpg",
        );
        let b = job_from(
            &dir,
            "storage_SD card/DCIM/a.jpg",
            "/storage/1234-AB/DCIM/a.jpg",
        );

        assert!(!same_copies(dir.path(), &BTreeMap::new(), &a, &b));
    }

    #[test]
    fn copies_same_uses_the_listed_sums_of_two_plain_files() {
        let dir = tempfile::tempdir().unwrap();
        put_at_time(&dir, "sdcard_1234-AB/DCIM/a.jpg", "photo", 100);
        put_at_time(&dir, "storage_SD card/DCIM/a.jpg", "photo", 200);
        let a = job_from(
            &dir,
            "sdcard_1234-AB/DCIM/a.jpg",
            "/storage/1234-AB/DCIM/a.jpg",
        );
        let b = job_from(
            &dir,
            "storage_SD card/DCIM/a.jpg",
            "/storage/1234-AB/DCIM/a.jpg",
        );
        let other = "f".repeat(64);

        assert!(same_copies(
            dir.path(),
            &BTreeMap::from([
                (
                    BackupRel::new("sdcard_1234-AB/DCIM/a.jpg").unwrap(),
                    "a".repeat(64)
                ),
                (
                    BackupRel::new("storage_SD card/DCIM/a.jpg").unwrap(),
                    "a".repeat(64)
                ),
            ]),
            &a,
            &b
        ));
        assert!(!same_copies(
            dir.path(),
            &BTreeMap::from([
                (BackupRel::new("sdcard_1234-AB/DCIM/a.jpg").unwrap(), other),
                (
                    BackupRel::new("storage_SD card/DCIM/a.jpg").unwrap(),
                    "a".repeat(64)
                ),
            ]),
            &a,
            &b
        ));
    }

    #[test]
    fn sealed_copies_with_the_same_time_are_the_same_without_opening() {
        use crate::password::{Scope, forget, set_password};
        let dir = tempfile::tempdir().unwrap();
        put_at_time(&dir, "sdcard_1234-AB/DCIM/a.jpg", "photo", 100);
        put_at_time(&dir, "storage_SD card/DCIM/a.jpg", "phot0", 100);
        set_password(dir.path(), "pw", Scope::All).unwrap();
        for rel in ["sdcard_1234-AB/DCIM/a.jpg", "storage_SD card/DCIM/a.jpg"] {
            let written = crate::store::write_file(
                dir.path(),
                &dir.path().join(rel),
                &fs::read(dir.path().join(rel)).unwrap(),
            )
            .unwrap();
            fs::File::options()
                .write(true)
                .open(&written)
                .unwrap()
                .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_100))
                .unwrap();
        }
        let sealed = |rel: &str| {
            dir.path()
                .join(format!("{rel}.{}", crate::password::crypt::EXT))
        };
        let a = job_from(
            &dir,
            &format!("sdcard_1234-AB/DCIM/a.jpg.{}", crate::password::crypt::EXT),
            "/storage/1234-AB/DCIM/a.jpg",
        );
        let b = job_from(
            &dir,
            &format!("storage_SD card/DCIM/a.jpg.{}", crate::password::crypt::EXT),
            "/storage/1234-AB/DCIM/a.jpg",
        );
        assert!(sealed("sdcard_1234-AB/DCIM/a.jpg").exists());
        forget(dir.path());

        assert!(same_copies(dir.path(), &BTreeMap::new(), &a, &b));
    }

    #[test]
    fn copies_with_the_same_file_are_not_said_to_be_left_out() {
        // Same bytes, other times, with no sums: the bytes are read and are equal.
        let dir = tempfile::tempdir().unwrap();
        put_at_time(&dir, "sdcard_1234-AB/DCIM/a.jpg", "photo", 100);
        put_at_time(&dir, "storage_SD card/DCIM/a.jpg", "photo", 200);
        let found = scan(dir.path(), Some("emulated self 1234-AB"), None, false).unwrap();
        let (a, b) = pair(&dir, &found);
        assert!(same_copies(dir.path(), &BTreeMap::new(), &a, &b));

        // The same sum listed for both, other times: the sums decide without reading.
        let dir = tempfile::tempdir().unwrap();
        put_at_time(&dir, "sdcard_1234-AB/DCIM/a.jpg", "photo", 100);
        put_at_time(&dir, "storage_SD card/DCIM/a.jpg", "phot0", 200);
        let sum = sha256(&dir.path().join("sdcard_1234-AB/DCIM/a.jpg")).unwrap();
        let sums = BTreeMap::from([
            (
                BackupRel::new("sdcard_1234-AB/DCIM/a.jpg").unwrap(),
                sum.clone(),
            ),
            (BackupRel::new("storage_SD card/DCIM/a.jpg").unwrap(), sum),
        ]);
        let found = scan(dir.path(), Some("emulated self 1234-AB"), None, false).unwrap();
        let (a, b) = pair(&dir, &found);
        assert!(same_copies(dir.path(), &sums, &a, &b));
    }

    fn job_from(dir: &tempfile::TempDir, rel: &str, remote: &str) -> Job {
        let local = dir.path().join(rel);
        Job {
            remote: remote.to_string(),
            size: plain_size(&local, fs::metadata(&local).unwrap().len()).unwrap(),
            mtime: mtime_of(&local),
            local,
        }
    }

    fn pair(dir: &tempfile::TempDir, found: &Scan) -> (Job, Job) {
        let mut jobs = found.jobs.iter().cloned();
        let latest = jobs.next().unwrap();
        let other = found
            .left
            .iter()
            .find(|l| l.why == Why::Same)
            .map(|l| {
                job_from(
                    dir,
                    l.local.strip_prefix(dir.path()).unwrap().to_str().unwrap(),
                    &l.remote,
                )
            })
            .unwrap();
        (latest, other)
    }

    #[test]
    fn the_later_copy_among_a_version_s_own_copies_goes_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let sdcard = root.join("sdcard_1234-AB/DCIM/a.jpg");
        let storage = root.join("storage_SD card/DCIM/a.jpg");
        for (path, bytes, time) in [(&sdcard, "old card", 100u64), (&storage, "old other", 200)] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
            set_test_time(path, time);
        }
        let rec = crate::library::Recorder::named(root, "r1", 1);
        rec.added(&sdcard, 8);
        rec.added(&storage, 9);
        rec.finish();
        let rec = crate::library::Recorder::named(root, "r2", 2);
        rec.keep_old(&sdcard).unwrap();
        rec.keep_old(&storage).unwrap();
        rec.finish();
        for (path, bytes, time) in [(&sdcard, "new card", 400u64), (&storage, "new other", 300)] {
            fs::remove_file(path).unwrap();
            fs::write(path, bytes).unwrap();
            set_test_time(path, time);
        }
        let first = as_of(root, "r1").unwrap();

        let scan = scan_as_of(root, Some("emulated self 1234-AB"), Some(&first), None).unwrap();

        assert_eq!(remotes(&scan.jobs), ["/storage/1234-AB/DCIM/a.jpg"]);
        assert_eq!(
            scan.jobs[0].local,
            root.join("history/r2/storage_SD card/DCIM/a.jpg")
        );
        assert_eq!(
            fs::read_to_string(&scan.jobs[0].local).unwrap(),
            "old other"
        );
    }

    #[test]
    fn picked_copies_of_one_file_take_the_later_one() {
        let dir = tempfile::tempdir().unwrap();
        put_at_time(&dir, "sdcard_1234-AB/DCIM/a.jpg", "old", 100);
        put_at_time(&dir, "storage_SD card/DCIM/a.jpg", "new", 200);
        let both: HashSet<PathBuf> = [
            dir.path().join("sdcard_1234-AB/DCIM/a.jpg"),
            dir.path().join("storage_SD card/DCIM/a.jpg"),
        ]
        .into_iter()
        .collect();

        let scan = scan(
            dir.path(),
            Some("emulated self 1234-AB"),
            Some(&both),
            false,
        )
        .unwrap();

        assert_eq!(
            scan.jobs[0].local,
            dir.path().join("storage_SD card/DCIM/a.jpg")
        );
    }

    #[test]
    fn one_unsafe_name_skips_only_that_file() {
        let dir = backup(&["files/a.txt", "files/b.txt"]);
        fs::write(
            dir.path().join("renamed.txt"),
            "files/a.txt\t/sdcard/x\\y.txt\nfiles/b.txt\t/sdcard/b real.txt\n",
        )
        .unwrap();
        let scan = scan(dir.path(), None, None, false).unwrap();
        assert_eq!(remotes(&scan.jobs), ["/sdcard/b real.txt"]);
        assert_eq!(left_names(&scan, Why::Unsafe), ["/sdcard/x\\y.txt"]);
    }

    #[test]
    fn phone_files_named_like_unfinished_copies_are_restored() {
        let dir = backup(&[
            "files/clip.mp4.part",
            "files/.hidden",
            "files/.phone-backup-1-0.part",
        ]);
        let (jobs, _) = saved_files(dir.path(), None).unwrap();
        assert_eq!(remotes(&jobs), ["/sdcard/.hidden", "/sdcard/clip.mp4.part"]);
    }

    #[test]
    fn a_file_saved_under_a_safe_staging_name_goes_back_under_its_own_name() {
        let dir = backup(&["files/Notes/.phone-backup-notes.part_"]);
        fs::write(
            dir.path().join("renamed.txt"),
            "files/Notes/.phone-backup-notes.part_\t/sdcard/Notes/.phone-backup-notes.part\n",
        )
        .unwrap();

        let (jobs, _) = saved_files(dir.path(), None).unwrap();

        assert_eq!(remotes(&jobs), ["/sdcard/Notes/.phone-backup-notes.part"]);
    }

    #[test]
    fn a_sealed_file_goes_back_under_its_own_name() {
        let dir = tempfile::tempdir().unwrap();
        let sealed = dir.path().join("files/a.jpg.pbenc");
        fs::create_dir_all(sealed.parent().unwrap()).unwrap();
        let plain_len = 5u64;
        let stored = crate::password::crypt::sealed_len(plain_len);
        fs::write(&sealed, vec![0u8; stored as usize]).unwrap();
        let (jobs, _) = saved_files(dir.path(), None).unwrap();
        assert_eq!(remotes(&jobs), ["/sdcard/a.jpg"]);
        assert_eq!(jobs[0].size, plain_len);
        assert!(!alone(&jobs[0]), "a sealed file still goes in a batch");
    }

    #[cfg(unix)]
    #[test]
    fn links_in_the_backup_are_left_alone() {
        let dir = backup(&["files/a.jpg"]);
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "x").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("files/link")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("files/s.txt"),
        )
        .unwrap();
        let scan = scan(dir.path(), None, None, false).unwrap();
        assert_eq!(remotes(&scan.jobs), ["/sdcard/a.jpg"]);
        assert_eq!(scan.links, 2);
    }

    #[cfg(unix)]
    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn the_listing_counts_folders_it_could_not_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = backup(&["files/a.jpg", "files/Locked/b.jpg"]);
        let locked = dir.path().join("files/Locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(
            fs::read_dir(&locked).is_err(),
            "this user reads any folder, as root does, so the test cannot run"
        );

        let listing = backup_listing(dir.path(), None);

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        let listing = listing.unwrap();
        assert_eq!(listing.files.len(), 1);
        assert_eq!(
            listing.note().unwrap(),
            "1 file or folder in the backup could not be read, so what it holds is left out."
        );
    }

    #[cfg(unix)]
    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn a_folder_that_cannot_be_read_is_an_error_for_all_saved_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = backup(&["files/a.jpg", "files/Locked/b.jpg"]);
        let locked = dir.path().join("files/Locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(
            fs::read_dir(&locked).is_err(),
            "this user reads any folder, as root does, so the test cannot run"
        );

        let err = all_saved_files(dir.path()).unwrap_err();

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(err.starts_with("Part of the backup in"), "{err}");
        assert!(err.ends_with("could not be read."), "{err}");
        let jobs = all_saved_files(dir.path()).unwrap();
        assert_eq!(remotes(&jobs), ["/sdcard/Locked/b.jpg", "/sdcard/a.jpg"]);
    }

    #[test]
    fn a_file_changed_after_the_backup_is_not_restored() {
        let dir = backup(&["files/a.jpg", "files/b.jpg", "files/c.jpg"]);
        let root = dir.path();
        let abc = sha256(&root.join("files/a.jpg")).unwrap();
        // c.jpg has no sum: it goes as before.
        fs::write(
            root.join(CHECKSUMS),
            format!("{abc}  files/a.jpg\n{abc}  files/b.jpg\n"),
        )
        .unwrap();
        fs::write(root.join("files/b.jpg"), "abd").unwrap();
        let (jobs, _) = saved_files(root, None).unwrap();
        let sums = backup_sums(root).unwrap();
        let folded = sums.as_ref().map(|s| FoldedMap::new(root, s));
        let want = expected_sums(root, folded.as_ref(), &jobs, None);

        let (changed, sent) =
            changed_since_backup(jobs.iter().collect(), &want, &|| false).unwrap();

        assert_eq!(
            remotes(&changed.into_iter().cloned().collect::<Vec<_>>()),
            ["/sdcard/b.jpg"]
        );
        assert_eq!(
            remotes(&sent.into_iter().cloned().collect::<Vec<_>>()),
            ["/sdcard/a.jpg", "/sdcard/c.jpg"]
        );
    }

    /// Every read of a file asks whether to stop first, so the asks count the reads.
    #[test]
    fn stop_while_files_are_checked_ends_without_reading_the_rest() {
        let dir = backup(&["files/a.mp4", "files/b.mp4", "files/c.mp4"]);
        let root = dir.path();
        // a.mp4 is as saved, and the others have changed.
        for (name, byte) in [("a", 1), ("b", 2), ("c", 2)] {
            fs::write(
                root.join(format!("files/{name}.mp4")),
                vec![byte; 32 * (1 << 18)],
            )
            .unwrap();
        }
        let saved = sha256(&root.join("files/a.mp4")).unwrap();
        let (jobs, _) = saved_files(root, None).unwrap();
        let want: HashMap<_, _> = jobs
            .iter()
            .map(|j| (j.local.clone(), saved.clone()))
            .collect();
        let asked = std::cell::Cell::new(0);
        let check = |stop_at: usize| {
            asked.set(0);
            changed_since_backup(jobs.iter().collect(), &want, &|| {
                asked.set(asked.get() + 1);
                asked.get() >= stop_at
            })
            .map(|(changed, rest)| (changed.len(), rest.len()))
        };

        assert_eq!(check(usize::MAX), Some((2, 1)));
        // Before each file, before each of its 32 reads and the one that finds its end, and
        // once at the end.
        assert_eq!(asked.get(), 3 * 34 + 1);
        for in_file in [0, 34] {
            // In the third read of a.mp4, then of b.mp4: once more before each file left, and
            // once at the end.
            assert_eq!(check(in_file + 4), None);
            assert_eq!(asked.get(), in_file + 4 + (2 - in_file / 34) + 1);
        }
        // After the last read: every file was read whole, and still none is sent.
        assert_eq!(check(3 * 34 + 1), None);
    }

    #[test]
    fn a_phone_hash_that_differs_marks_the_copy_broken() {
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let at = [
            "/sdcard/t/1.jpg",
            "/sdcard/t/2.jpg",
            "/sdcard/t/3.jpg",
            "/sdcard/t/4.jpg",
        ];
        let sums = [Some(a.clone()), Some(a.clone()), Some(a.clone()), None];
        let said = Each {
            out: format!("{}  {}\n{b}  {}\n", a.to_uppercase(), at[0], at[1]),
            unanswered: Vec::new(),
        };

        let bad = differ_on_phone(&said, &at, &sums);

        // 2 differs, 3 got no sum from the phone, 4 has no sum here to compare with.
        assert_eq!(bad, HashSet::from([1, 2]));
        let cut = Each {
            unanswered: vec![at[0].into()],
            ..said
        };
        assert!(differ_on_phone(&cut, &at, &sums).contains(&0));
    }

    #[test]
    fn unreadable_checksums_are_an_error_not_every_file_cut_off() {
        let dir = backup(&["files/a.jpg"]);
        fs::write(dir.path().join(CHECKSUMS), [0xff, b'\n']).unwrap();
        let e = backup_sums(dir.path()).unwrap_err();

        assert!(e.starts_with("Cannot read") && e.contains(CHECKSUMS), "{e}");
    }

    #[test]
    fn an_unreadable_rename_list_stops_the_listing() {
        let dir = backup(&["files/_CON.txt"]);
        fs::write(dir.path().join(crate::backup::RENAMED), [0xff]).unwrap();

        let e = saved_files(dir.path(), None).unwrap_err();

        assert!(e.contains(crate::backup::RENAMED), "{e}");
    }

    #[test]
    fn checksums_changed_or_gone_since_they_were_signed_are_noted() {
        use crate::password::{Scope, forget, set_password};
        let dir = backup(&["files/a.jpg"]);
        let root = dir.path();
        let line = |sum: &str| format!("{}  files/a.jpg\n", sum.repeat(64));
        fs::write(root.join(CHECKSUMS), line("0")).unwrap();
        set_password(root, "pw", Scope::All).unwrap();

        let signed = sums_changed(root);
        fs::write(root.join(CHECKSUMS), line("1")).unwrap();
        let changed = sums_changed(root);
        fs::remove_file(root.join(CHECKSUMS)).unwrap();
        let gone = sums_changed(root);
        fs::write(root.join(CHECKSUMS), line("0")).unwrap();
        fs::remove_file(root.join(crate::password::SIGNED_LISTS)).unwrap();
        let unsigned = sums_changed(root);
        forget(root);

        assert!(!signed);
        assert!(changed);
        assert!(gone);
        assert!(unsigned);
    }

    #[test]
    fn a_backup_from_before_checksums_is_trusted() {
        let dir = backup(&["files/a.jpg"]);
        let (jobs, _) = saved_files(dir.path(), None).unwrap();
        let sums = backup_sums(dir.path()).unwrap();
        assert!(sums.is_none());
        assert!(not_whole(dir.path(), None, &jobs).is_empty());
    }

    #[test]
    fn the_picker_list_names_files_whose_names_are_not_safe_on_the_phone() {
        let listing = Listing {
            unsafe_names: vec!["/sdcard/a\\b".into()],
            ..Listing::default()
        };

        assert_eq!(
            listing.note().unwrap(),
            "1 file is left out because their names on the phone are not safe to write to, for example /sdcard/a\\b."
        );
    }

    #[test]
    fn what_is_left_out_is_said() {
        let scan = Scan {
            left: vec![Left {
                local: PathBuf::from("files/a\\b"),
                remote: "/sdcard/a\\b".into(),
                why: Why::Unsafe,
            }],
            unreadable: 2,
            links: 1,
            missing: vec![("9999-ZZ".into(), 4)],
            ..Scan::default()
        };
        let job = Job {
            remote: "/sdcard/cut.mp4".into(),
            size: 1,
            mtime: 0,
            local: PathBuf::from("files/cut.mp4"),
        };
        let said = left_out_lines(&scan, &[&job]).join("\n");
        assert_eq!(
            said,
            "1 file is not put back because the backup has no checksum for them, so they may not have been saved whole, for example /sdcard/cut.mp4. Back up the phone again to save them whole.\n\
             1 file is not put back because their names on the phone are not safe to write to, for example /sdcard/a\\b.\n\
             2 files or folders in the backup could not be read, so what they hold is not put back.\n\
             1 link or shortcut folder in the backup was left alone: a link can lead anywhere on this computer.\n\
             This phone has no SD card named 9999-ZZ, so the 4 files saved from it cannot be restored."
        );
    }

    #[test]
    fn picked_leftovers_are_named_with_up_to_three_examples() {
        let scan = Scan {
            leftovers: vec![
                "/sdcard/a.jpg".into(),
                "/sdcard/b.jpg".into(),
                "/sdcard/c.jpg".into(),
                "/sdcard/d.jpg".into(),
            ],
            ..Scan::default()
        };

        assert_eq!(
            left_out_lines(&scan, &[]),
            [
                "4 files are not put back because they could not be read in the backup or are no longer there, for example /sdcard/a.jpg, /sdcard/b.jpg, /sdcard/c.jpg."
            ]
        );
        assert_eq!(not_put_back(&scan, &[]), 4);
    }

    #[test]
    fn every_file_left_out_counts_as_not_put_back() {
        let scan = Scan {
            left: vec![
                Left {
                    local: PathBuf::from("files/a\\b"),
                    remote: "/sdcard/a\\b".into(),
                    why: Why::Unsafe,
                },
                Left {
                    local: PathBuf::from("history/r1/files/old.txt"),
                    remote: "/sdcard/old.txt".into(),
                    why: Why::MissingOld,
                },
                Left {
                    local: PathBuf::from("files/A.txt"),
                    remote: "/sdcard/A.txt".into(),
                    why: Why::Twin,
                },
            ],
            unreadable: 2,
            links: 1,
            missing: vec![("9999-ZZ".into(), 4)],
            unplaced: vec![("SD card".into(), 3)],
            ..Scan::default()
        };
        let cut = job("files/cut.mp4", "/sdcard/cut.mp4", 1);

        assert_eq!(not_put_back(&scan, &[&cut]), 14);
        assert_eq!(not_put_back(&Scan::default(), &[]), 0);
    }

    fn job(local: &str, remote: &str, size: u64) -> Job {
        Job {
            remote: remote.into(),
            size,
            mtime: 0,
            local: PathBuf::from(local),
        }
    }

    #[test]
    fn sealed_files_of_one_folder_go_in_one_push() {
        let jobs = [
            job("files/D/a.jpg.pbenc", "/sdcard/D/a.jpg", 10),
            job("files/D/b.jpg.pbenc", "/sdcard/D/b.jpg", 10),
            job("files/D/c.jpg", "/sdcard/D/c.jpg", 10),
        ];
        let group: Vec<&Job> = jobs.iter().collect();
        let plan: Vec<usize> = plan_pushes(&group).iter().map(Vec::len).collect();
        assert_eq!(plan, [3]);
    }

    #[test]
    fn renamed_files_are_pushed_one_by_one_after_the_batch() {
        let jobs = [
            job("files/D/_CON.txt", "/sdcard/D/CON.txt", 1),
            job("files/D/a.jpg", "/sdcard/D/a.jpg", 1),
        ];
        let group: Vec<&Job> = jobs.iter().collect();
        let plan = plan_pushes(&group);
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[1][0].remote, "/sdcard/D/CON.txt");
    }

    #[test]
    fn a_batch_holds_at_most_a_hundred_files_and_a_gigabyte_of_copies() {
        let many: Vec<Job> = (0..150)
            .map(|i| {
                job(
                    &format!("files/D/{i}.jpg"),
                    &format!("/sdcard/D/{i}.jpg"),
                    1,
                )
            })
            .collect();
        let group: Vec<&Job> = many.iter().collect();
        let plan: Vec<usize> = plan_pushes(&group).iter().map(Vec::len).collect();
        assert_eq!(plan, [100, 50]);
        let videos: Vec<Job> = (0..3)
            .map(|i| {
                job(
                    &format!("files/D/{i}.mp4.pbenc"),
                    &format!("/sdcard/D/{i}.mp4"),
                    600_000_000,
                )
            })
            .collect();
        let group: Vec<&Job> = videos.iter().collect();
        let plan: Vec<usize> = plan_pushes(&group).iter().map(Vec::len).collect();
        assert_eq!(plan, [1, 1, 1]);
    }

    /// The batches `plan_batches` makes of `jobs`, each as its folders with how many files.
    fn planned(jobs: &[Job]) -> Vec<Vec<(&str, usize)>> {
        plan_batches(jobs)
            .iter()
            .map(|b| b.iter().map(|p| (p.dir, p.jobs.len())).collect())
            .collect()
    }

    #[test]
    fn small_folders_share_a_batch_of_at_most_a_hundred_files() {
        let mut jobs: Vec<Job> = (0..60)
            .flat_map(|dir| {
                (0..2).map(move |i| {
                    // The second file of each has another name in the backup.
                    let (local, name) = [("a.jpg", "a.jpg"), ("b_.jpg", "b:.jpg")][i];
                    job(
                        &format!("files/{dir:02}/{local}"),
                        &format!("/sdcard/{dir:02}/{name}"),
                        1,
                    )
                })
            })
            .collect();
        // Files beside the folders, and a folder that starts with another's name.
        jobs.insert(0, job("files/00.jpg", "/sdcard/00.jpg", 1));
        jobs.insert(1, job("files/00 b/a.jpg", "/sdcard/00 b/a.jpg", 1));

        let plan = planned(&jobs);

        assert_eq!(plan.len(), 2, "{plan:?}");
        assert_eq!(plan[0][..2], [("/sdcard", 1), ("/sdcard/00", 2)]);
        let sizes = |b: &Vec<(&str, usize)>| b.iter().map(|p| p.1).sum::<usize>();
        assert_eq!(plan.iter().map(sizes).collect::<Vec<_>>(), [100, 22]);
    }

    #[test]
    fn a_batch_holds_files_of_one_storage_only() {
        let jobs = [
            job("files/a/1", "/sdcard/a/1", 1),
            job("sdcard_1-2/1", "/storage/1-2/1", 1),
            job("sdcard_1-2/a/1", "/storage/1-2/a/1", 1),
            job("sdcard_1-3/a/1", "/storage/1-3/a/1", 1),
        ];

        assert_eq!(
            planned(&jobs),
            [
                vec![("/sdcard/a", 1)],
                vec![("/storage/1-2", 1), ("/storage/1-2/a", 1)],
                vec![("/storage/1-3/a", 1)],
            ]
        );
    }

    #[test]
    fn folders_of_big_files_go_in_batches_of_their_own() {
        let video = |dir: &str, i: usize, end: &str| {
            job(
                &format!("files/{dir}/{i}.mp4{end}"),
                &format!("/sdcard/{dir}/{i}.mp4"),
                600_000_000,
            )
        };
        let small = |dir: &str| job(&format!("files/{dir}/a"), &format!("/sdcard/{dir}/a"), 1);
        let plain = [
            small("a"),
            video("b", 1, ""),
            video("b", 2, ""),
            small("c"),
            small("d"),
        ];
        let sealed = [
            video("a", 1, ".pbenc"),
            video("a", 2, ".pbenc"),
            video("b", 1, ".pbenc"),
        ];

        assert_eq!(
            planned(&plain),
            [
                vec![("/sdcard/a", 1)],
                vec![("/sdcard/b", 2)],
                vec![("/sdcard/c", 1), ("/sdcard/d", 1)],
            ]
        );
        // Each may need a plain copy on this computer, so no two go together.
        assert_eq!(
            planned(&sealed),
            [
                vec![("/sdcard/a", 1)],
                vec![("/sdcard/a", 1)],
                vec![("/sdcard/b", 1)]
            ]
        );
    }

    #[test]
    fn a_same_name_different_size_file_is_reported_not_already_there() {
        let jobs = [
            job("files/a.jpg", "/sdcard/a.jpg", 5),
            job("files/b c.jpg", "/sdcard/b c.jpg", 5),
            job("files/d.jpg", "/sdcard/d.jpg", 5),
        ];
        let skipped: Vec<&Job> = jobs.iter().collect();

        let (same, other) = split_by_size(&skipped, "5 /sdcard/a.jpg\r\n0 /sdcard/b c.jpg\n");

        assert_eq!(same, 2);
        assert_eq!(remotes_of(&other), ["/sdcard/b c.jpg"]);
        assert_eq!(
            other_size_line(&other, true).unwrap(),
            "1 file on the phone has the same name as one in the backup but a different size, so the backup's copy was not put back, for example /sdcard/b c.jpg."
        );
    }

    fn remotes_of<'a>(jobs: &[&'a Job]) -> Vec<&'a str> {
        jobs.iter().map(|j| j.remote.as_str()).collect()
    }

    #[test]
    fn free_space_is_read_from_stat_or_df() {
        let df = "Filesystem     1K-blocks    Used Available Use% Mounted on\n\
                  /dev/fuse       56692676 8123456  48569220  15% /storage/emulated\n";

        assert_eq!(free_from_stat("1000 4096\n"), Some(4_096_000));
        assert_eq!(free_from_stat("stat: unknown option -- f\n"), None);
        assert_eq!(free_from_df(df), Some(48_569_220 * 1024));
        assert_eq!(free_from_df("df: unknown option -- k\n"), None);
        assert_eq!(
            free_from_df("Filesystem 1K-blocks Used Available Use% Mounted on\n"),
            None
        );
    }

    #[test]
    fn unknown_free_space_is_said() {
        let unknown = || {
            vec![format!(
                "{SPACE_UNKNOWN} the SD card, where the restore needs 5 KB."
            )]
        };

        let check = space_lines(unknown(), true, false).unwrap();
        let stop = space_lines(unknown(), false, false).unwrap_err();
        let went_on = space_lines(unknown(), false, true).unwrap();

        assert_eq!(
            check,
            [
                "The phone did not say how much space is free on the SD card, where the restore needs 5 KB. You will be asked before anything is copied."
            ]
        );
        assert_eq!(
            stop,
            "The phone did not say how much space is free on the SD card, where the restore needs 5 KB. Nothing was copied. Make sure there is room, then restore again and choose to go on."
        );
        assert_eq!(
            went_on,
            [
                "The phone did not say how much space is free on the SD card, where the restore needs 5 KB. It went ahead as you chose."
            ]
        );
    }

    #[test]
    fn too_little_free_space_stops_the_restore() {
        let e = room("the phone", 300_000_000, 409_600_000 - 200_000_000).unwrap_err();

        assert!(e.starts_with("Not enough space on the phone"), "{e}");
    }

    #[test]
    fn enough_free_space_says_nothing() {
        assert_eq!(room("the phone", 5_000, 4_096_000_000), Ok(()));
    }

    #[test]
    fn an_unknown_answer_is_not_taken_for_absent() {
        let said = parse_present("Y /sdcard/a.jpg\n? /sdcard/Hidden/b.jpg\nphone-backup-checked\n");

        assert_eq!(
            said,
            Some(Present {
                there: HashSet::from(["/sdcard/a.jpg".to_string()]),
                unknown: HashSet::from(["/sdcard/Hidden/b.jpg".to_string()]),
            })
        );
    }

    #[test]
    fn a_folder_that_could_not_be_made_is_named() {
        let one = BTreeMap::from([("/storage/1234-AB/Music", 3)]);
        let two = BTreeMap::from([("/storage/1234-AB/Music", 3), ("/storage/1234-AB/DCIM", 1)]);

        assert_eq!(
            not_made_line(&one),
            "3 files could not be copied because the phone could not make the folder /storage/1234-AB/Music. Check that the phone or its SD card can be written to."
        );
        assert_eq!(
            not_made_line(&two),
            "4 files could not be copied because the phone could not make 2 folders for them, for example /storage/1234-AB/DCIM. Check that the phone or its SD card can be written to."
        );
    }

    #[test]
    fn a_cut_off_answer_is_none() {
        assert_eq!(parse_present("Y /sdcard/a.jpg\n"), None);
        assert_eq!(parse_present(""), None);
    }

    #[test]
    fn sd_cards_restored_to_are_rescanned() {
        let reached = BTreeSet::from(["/sdcard".to_string(), "/storage/1A2B-3C4D".to_string()]);

        assert_eq!(scan_volumes(&reached), ["external_primary", "1a2b-3c4d"]);
    }

    #[test]
    fn storage_is_the_phone_or_its_card() {
        assert_eq!(storage_of("/sdcard/DCIM/a.jpg"), "/sdcard");
        assert_eq!(
            storage_of("/storage/1234-AB/Music/s.mp3"),
            "/storage/1234-AB"
        );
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
            assert!(
                validate_restore_destination("/sdcard", path).is_err(),
                "{path}"
            );
        }
        for (root, path) in [
            (
                "/storage/emulated",
                "/storage/emulated/0/Android/data/com.x/f",
            ),
            ("/storage/self", "/storage/self/primary/DCIM/a.jpg"),
        ] {
            assert!(validate_restore_destination(root, path).is_err(), "{path}");
        }
        assert!(validate_restore_destination("/sdcard", "/sdcard/DCIM/a.jpg").is_ok());
        assert!(validate_restore_destination("/storage/ABCD", "/storage/ABCD/a.jpg").is_ok());
    }

    #[test]
    fn an_unsafe_destination_names_the_path_and_not_a_restore() {
        let e = validate_restore_destination("/sdcard", "/sdcard/../x").unwrap_err();
        assert!(e.ends_with(": /sdcard/../x"), "{e}");
        assert!(!e.contains("restore"), "{e}");
    }

    /// Against a real phone or emulator; they touch only `/data/local/tmp`, `/sdcard/E2E` and
    /// folders of their own, which they remove.
    mod on_phone {
        use super::*;
        use crate::password::{Scope, protect, set_password};
        use crate::phone::{AdbDevice, shell};

        fn serial() -> String {
            std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL")
        }

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn present_sees_a_dangling_link() {
            let serial = serial();
            let link = "/data/local/tmp/phone-backup-dangling";
            shell(
                &serial,
                &format!("rm -f {link}; ln -s /data/local/tmp/phone-backup-nothing {link}"),
            );

            let said = present(&AdbDevice::new(&serial), [link].into_iter());

            shell(&serial, &format!("rm -f {link}"));
            assert!(said.unwrap().there.contains(link));
        }

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn restored_sd_photos_appear_in_media_store() {
            let device = AdbDevice::new(serial());
            // Before Android 10 a phone cannot be asked to scan a storage; a restore there says
            // to restart the phone instead.
            let sdk = device.shell("getprop ro.build.version.sdk").unwrap();
            if sdk.trim().parse::<u32>().is_ok_and(|sdk| sdk < 29) {
                return;
            }
            let names = storage_names(&device.shell(STORAGES).unwrap()).unwrap();
            let card = names
                .iter()
                .find(|n| !["emulated", "self"].contains(&n.as_str()))
                .expect("an emulator with an SD card");
            let photo = format!("/storage/{card}/E2E/phone-backup-scan.jpg");
            device
                .shell(&format!(
                    "mkdir -p /storage/{card}/E2E && echo x > {}",
                    sh_quote(&photo)
                ))
                .unwrap();

            rescan(&device, &BTreeSet::from([format!("/storage/{card}")]));
            let listed = device
                .shell(&format!(
                    "content query --uri content://media/{}/file --projection _data",
                    card.to_lowercase()
                ))
                .unwrap();

            device
                .shell(&format!("rm -f {}", sh_quote(&photo)))
                .unwrap();
            assert!(listed.contains(&photo), "{listed}");
        }

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn restore_reads_free_space() {
            let device = AdbDevice::new(serial());

            let df = device.shell("df -k /sdcard").unwrap();
            let free = free_space(&device, "/sdcard");

            // Android 6's df takes no -k and prints sizes like 5.6G, with no use percentage;
            // stat -f answers there.
            if df.contains('%') {
                assert!(free_from_df(&df).is_some_and(|n| n > 0), "{df}");
            }
            assert!(free.is_some_and(|n| n > 0), "{free:?}");
        }

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn restored_files_match_their_backup_hash() {
            let device = AdbDevice::new(serial());
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let file = root.join("files/E2E/restore-hash/a.bin");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let bytes: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
            fs::write(&file, &bytes).unwrap();
            let sum = sha256(&file).unwrap();
            fs::write(
                root.join(CHECKSUMS),
                format!("{sum}  files/E2E/restore-hash/a.bin\n"),
            )
            .unwrap();
            let remote = "/sdcard/E2E/restore-hash/a.bin";
            device.shell("rm -rf /sdcard/E2E/restore-hash").unwrap();
            // Older Android versions have no sha256sum: there the size is all the phone can check.
            let can_hash = device.can_hash();

            let (said, failed) = restore_files(&device, root, None, None, false, &|_| {}).unwrap();
            let on_phone = match can_hash {
                true => device.shell(&format!("sha256sum {}", sh_quote(remote))),
                false => device.shell(&format!("stat -c %s {}", sh_quote(remote))),
            }
            .unwrap();

            device.shell("rm -rf /sdcard/E2E/restore-hash").unwrap();
            assert_eq!(failed, 0, "{said}");
            assert!(said.starts_with("Copied 1 file back"), "{said}");
            assert_eq!(said.contains("by size only"), !can_hash, "{said}");
            match can_hash {
                true => assert!(on_phone.starts_with(&sum), "{on_phone}"),
                false => assert_eq!(on_phone.trim(), bytes.len().to_string()),
            }
        }

        /// Folders on the phone removed when the test ends, passed or failed.
        struct Gone(Vec<String>);

        impl Drop for Gone {
            fn drop(&mut self) {
                let device = AdbDevice::new(serial());
                for folder in &self.0 {
                    let _ = device.shell(&format!("rm -rf {}", sh_quote(folder)));
                }
            }
        }

        /// Makes a backup under `root` of `files`: (path inside the backup, bytes, seconds since
        /// 1970 for its date), with a checksum for each.
        fn saved(root: &Path, files: &[(String, Vec<u8>, u64)]) {
            let mut sums = String::new();
            for (rel, bytes, secs) in files {
                let path = root.join(rel);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, bytes).unwrap();
                fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(*secs))
                    .unwrap();
                sums += &format!("{}  {rel}\n", sha256(&path).unwrap());
            }
            fs::write(root.join(CHECKSUMS), sums).unwrap();
        }

        /// `count` small files in the backup folder `folder` under `files`, a minute apart from
        /// 1 January 2020.
        fn many(
            folder: &str,
            count: usize,
            name: impl Fn(usize) -> String,
        ) -> Vec<(String, Vec<u8>, u64)> {
            (0..count)
                .map(|i| {
                    (
                        format!("files/{folder}/{}", name(i)),
                        format!("{i}\n").into_bytes(),
                        1_577_836_800 + 60 * i as u64,
                    )
                })
                .collect()
        }

        /// What `ls -a` shows in the phone folder `dir`, without `.` and `..`.
        fn listed(device: &AdbDevice, dir: &str) -> BTreeSet<String> {
            device
                .shell(&format!("ls -a {}", sh_quote(dir)))
                .unwrap()
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !["", ".", ".."].contains(&l.as_str()))
                .collect()
        }

        /// A restore's temporary folders left in `dir` or beside it.
        fn left_over(device: &AdbDevice, dir: &str) -> String {
            let parent = dir.rsplit_once('/').unwrap().0;
            device
                .shell(&format!(
                    "find {d} -name '{TEMP_NAME}*'; ls -a {p} | grep -F {TEMP_NAME}; true",
                    d = sh_quote(dir),
                    p = sh_quote(parent),
                ))
                .unwrap()
        }

        const TEMP_NAME: &str = ".phone-backup-restore-";

        /// The phone's date of each file in `dir`, by name.
        fn dates(device: &AdbDevice, dir: &str) -> BTreeMap<String, u64> {
            device
                .shell(&format!("cd {} && stat -c '%Y %n' *", sh_quote(dir)))
                .unwrap()
                .lines()
                .filter_map(|l| {
                    let (secs, name) = l.trim().split_once(' ')?;
                    Some((name.to_string(), secs.parse().ok()?))
                })
                .collect()
        }

        /// The date each file of `files` should have on the phone, by name.
        fn wanted(files: &[(String, Vec<u8>, u64)]) -> BTreeMap<String, u64> {
            files
                .iter()
                .map(|(rel, _, secs)| (rel.rsplit('/').next().unwrap().to_string(), *secs))
                .collect()
        }

        /// Checklist step 30: more files than one batch takes, from a backup locked for
        /// everything, go back with their dates.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_protected_backup_restores_in_batches_with_its_dates() {
            let device = AdbDevice::new(serial());
            let phone_dir = "/sdcard/E2E-dates";
            let _gone = Gone(vec![phone_dir.into()]);
            device.shell(&format!("rm -rf {phone_dir}")).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let files = many("E2E-dates", BATCH_FILES + 20, |i| format!("f{i}.txt"));
            saved(root, &files);
            set_password(root, "e2e password", Scope::All).unwrap();
            protect(root, &|_| {}).unwrap();

            let (said, failed) = restore_files(&device, root, None, None, false, &|_| {}).unwrap();

            assert_eq!(failed, 0, "{said}");
            assert_eq!(dates(&device, phone_dir), wanted(&files));
        }

        /// Checklist step 35. Needs the emulator on TCP too (`adb connect 127.0.0.1:5555`): the
        /// first restore goes that way and is cut by disconnecting it.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_restore_cut_by_an_unplug_finishes_next_time() {
            let tcp = "127.0.0.1:5555";
            let device = AdbDevice::new(serial());
            let phone_dir = "/sdcard/E2E-cut";
            let _gone = Gone(vec![phone_dir.into()]);
            device.shell(&format!("rm -rf {phone_dir}")).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let files = many("E2E-cut", BATCH_FILES + 50, |i| format!("f{i}.txt"));
            saved(dir.path(), &files);
            let unplugged = std::cell::Cell::new(false);
            let unplug_in_the_second_batch = |m: Msg| {
                if let Msg::Progress { done, .. } = m
                    && done > 0
                    && !unplugged.get()
                {
                    unplugged.set(true);
                    let _ = crate::phone::adb().args(["disconnect", tcp]).output();
                }
            };

            let cut = restore_files(
                &AdbDevice::new(tcp),
                dir.path(),
                None,
                None,
                false,
                &unplug_in_the_second_batch,
            );
            let _ = crate::phone::adb().args(["connect", tcp]).output();
            let (said, failed) =
                restore_files(&device, dir.path(), None, None, false, &|_| {}).unwrap();

            assert!(unplugged.get());
            assert!(
                cut.as_ref().map_or(true, |(_, failed)| *failed > 0),
                "{cut:?}"
            );
            assert_eq!(failed, 0, "{said}");
            let names: BTreeSet<String> = wanted(&files).into_keys().collect();
            assert_eq!(listed(&device, phone_dir), names);
            assert_eq!(left_over(&device, phone_dir).trim(), "");
        }

        /// Checklist step 36: files go back to the phone's own storage and to its SD card, each
        /// to its own folder with its own date. The Android 6 emulator stands for the older
        /// phones; from Android 10 the emulator must have an SD card.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn files_go_back_to_the_phone_and_its_sd_card_with_their_dates() {
            let device = AdbDevice::new(serial());
            let sdk = device.shell("getprop ro.build.version.sdk").unwrap();
            let names = storage_names(&device.shell(STORAGES).unwrap()).unwrap();
            let card = names
                .into_iter()
                .find(|n| !["emulated", "self"].contains(&n.as_str()));
            if sdk.trim().parse::<u32>().is_ok_and(|sdk| sdk >= 29) {
                assert!(card.is_some(), "an emulator with an SD card");
            }
            let mut places = vec![("files".to_string(), "/sdcard/E2E-home".to_string())];
            if let Some(card) = &card {
                places.push((
                    format!("sdcard_{card}"),
                    format!("/storage/{card}/E2E-card"),
                ));
            }
            let _gone = Gone(places.iter().map(|p| p.1.clone()).collect());
            let dir = tempfile::tempdir().unwrap();
            let mut files = Vec::new();
            for (n, (saved_in, on_phone)) in places.iter().enumerate() {
                device.shell(&format!("rm -rf {on_phone}")).unwrap();
                let folder = on_phone.rsplit('/').next().unwrap();
                files.push((
                    format!("{saved_in}/{folder}/sub/f{n}.txt"),
                    b"x\n".to_vec(),
                    1_577_836_800 + n as u64 * 86_400,
                ));
            }
            saved(dir.path(), &files);

            let (said, failed) =
                restore_files(&device, dir.path(), None, None, false, &|_| {}).unwrap();

            assert_eq!(failed, 0, "{said}");
            for ((_, on_phone), file) in places.iter().zip(&files) {
                let sub = format!("{on_phone}/sub");
                assert_eq!(dates(&device, &sub), wanted(std::slice::from_ref(file)));
                assert_eq!(left_over(&device, &sub).trim(), "", "{on_phone}");
                assert_eq!(left_over(&device, on_phone).trim(), "", "{on_phone}");
            }
        }

        /// Checklist step 37: names over 80 characters make long command lines, which Android 6
        /// cuts shorter than newer phones.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_folder_of_long_names_restores_whole() {
            let device = AdbDevice::new(serial());
            let phone_dir = "/sdcard/E2E-long";
            let _gone = Gone(vec![phone_dir.into()]);
            device.shell(&format!("rm -rf {phone_dir}")).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let files = many("E2E-long", 150, |i| {
                format!("{i:03} {}.txt", "a fairly long name ".repeat(5).trim_end())
            });
            assert!(
                files
                    .iter()
                    .all(|f| f.0.rsplit('/').next().unwrap().len() > 80)
            );
            saved(dir.path(), &files);

            let (said, failed) =
                restore_files(&device, dir.path(), None, None, false, &|_| {}).unwrap();

            assert_eq!(failed, 0, "{said}");
            assert!(said.starts_with("Copied 150 files back"), "{said}");
            let names: BTreeSet<String> = wanted(&files).into_keys().collect();
            assert_eq!(listed(&device, phone_dir), names);
        }

        /// Checklist step 163: small folders share the lines sent to the phone, whose shell must
        /// read each name back as it is, whatever it holds, and put each file in its own folder.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn many_small_folders_go_back_whole() {
            let device = AdbDevice::new(serial());
            let phone_dir = "/sdcard/E2E-folders";
            let _gone = Gone(vec![phone_dir.into()]);
            device.shell(&format!("rm -rf {phone_dir}")).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let folders = [
                "it's $HOME",
                "`id` & (b)",
                "-n",
                ".hid",
                "é 日本",
                "~",
                "#[a]",
            ];
            let names = ["-e", "a'b; c$d.txt", "[a-z].txt", ".nomedia", "é 日本.txt"];
            let mut files = Vec::new();
            for i in 0..130 {
                let folder = format!("{i:03} {}", folders[i % folders.len()]);
                files.push((
                    format!("files/E2E-folders/{folder}/{}", names[i % names.len()]),
                    format!("{i}\n").into_bytes(),
                    1_577_836_800 + 60 * i as u64,
                ));
            }
            saved(dir.path(), &files);

            let (said, failed) =
                restore_files(&device, dir.path(), None, None, false, &|_| {}).unwrap();
            let (again, failed_again) =
                restore_files(&device, dir.path(), None, None, false, &|_| {}).unwrap();

            assert_eq!(failed, 0, "{said}");
            assert!(said.starts_with("Copied 130 files back"), "{said}");
            assert_eq!(failed_again, 0, "{again}");
            assert!(again.contains("130 files were already there"), "{again}");
            let on_phone = device
                .shell(&format!(
                    "find {phone_dir} -type f -exec stat -c '%Y %n' {{}} \\;"
                ))
                .unwrap();
            let on_phone: BTreeSet<&str> = on_phone.lines().map(str::trim_end).collect();
            let wanted: Vec<String> = files
                .iter()
                .map(|(rel, _, secs)| format!("{secs} {}", rel.replacen("files", "/sdcard", 1)))
                .collect();
            assert_eq!(on_phone, wanted.iter().map(String::as_str).collect());
            for i in [0, 1, 99, 100, 129] {
                let at = files[i].0.replacen("files", "/sdcard", 1);
                let held = device.shell(&format!("cat {}", sh_quote(&at))).unwrap();
                assert_eq!(held.trim_end(), i.to_string(), "{at}");
            }
            assert_eq!(left_over(&device, phone_dir).trim(), "");
        }

        /// Checklist step 70: a file whose copy on this computer changed since the backup stays
        /// back, and the result says so; with Check files off it goes back.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_file_changed_on_this_computer_stays_back_until_checks_are_off() {
            let device = AdbDevice::new(serial());
            let phone_dir = "/sdcard/E2E-changed";
            let _gone = Gone(vec![phone_dir.into()]);
            device.shell(&format!("rm -rf {phone_dir}")).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let files = vec![
                (
                    "files/E2E-changed/a.jpg".to_string(),
                    b"AAAA".to_vec(),
                    1_577_836_800,
                ),
                (
                    "files/E2E-changed/b.jpg".to_string(),
                    b"BBBB".to_vec(),
                    1_577_836_800,
                ),
            ];
            saved(dir.path(), &files);
            // One byte changed, same size, as a hex editor would.
            fs::write(dir.path().join("files/E2E-changed/a.jpg"), b"AAAB").unwrap();

            let (said, _) = restore_files(&device, dir.path(), None, None, false, &|_| {}).unwrap();
            let first = listed(&device, phone_dir);
            let unchecked = Pick {
                check_before_restore: false,
                ..Pick::default()
            };
            let (again, failed) =
                restore_files_as(&device, dir.path(), None, None, false, &unchecked, &|_| {})
                    .unwrap();

            assert!(
                said.contains("1 file changed on this computer since the backup"),
                "{said}"
            );
            assert_eq!(first, BTreeSet::from(["b.jpg".to_string()]));
            assert_eq!(failed, 0, "{again}");
            let a = device.shell(&format!("cat {phone_dir}/a.jpg")).unwrap();
            assert_eq!(a, "AAAB");
        }

        /// Checklist step 129: one publish line checks each copy against its own size and moves
        /// only whole copies into free places.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_publish_line_moves_whole_copies_only_and_replaces_nothing() {
            let device = AdbDevice::new(serial());
            let (dir, temp) = ("/sdcard/E2E-publish", "/sdcard/E2E-publish/temp");
            let _gone = Gone(vec![dir.into()]);
            device.shell(&format!("rm -rf {dir}")).unwrap();
            device
                .shell(&format!(
                    "mkdir -p {temp} && printf restored > {temp}/whole && printf rest > {temp}/short && printf restored > {temp}/taken && printf kept > {dir}/taken"
                ))
                .unwrap();
            // The missing one first, so the phone proves its one stat still prints the copies
            // after one it cannot find.
            let copies = ["missing", "whole", "short", "taken"].map(|name| Copy {
                at: format!("{temp}/{name}"),
                size: 8,
            });

            let done = publish(&device, &copies);

            assert_eq!(done.moved, HashSet::from([1]));
            assert_eq!(done.had, HashSet::from([3]));
            assert!(done.unanswered.is_empty());
            let cat = |path: &str| device.shell(&format!("cat {path}")).unwrap();
            assert_eq!(cat(&format!("{dir}/whole")), "restored");
            assert_eq!(cat(&format!("{dir}/taken")), "kept");
            assert_eq!(cat(&format!("{temp}/short")), "rest");
            assert_eq!(cat(&format!("{temp}/taken")), "restored");
            let there = device
                .shell(&format!(
                    "[ -e {dir}/short ] && echo there; [ -e {dir}/missing ] && echo there; true"
                ))
                .unwrap();
            assert_eq!(there, "");
        }
    }
}
