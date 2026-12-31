//! Where each phone file goes in the backup. A phone file keeps the same path in the backup on
//! every run, whatever was picked, so its older copies and its entry in `renamed.txt` stay its own.

use crate::disk::{BackupRel, NameCount, fold_case, is_staging, safe_name_on};
use crate::password::crypt;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A phone file's name as it is saved on this computer: legal on Windows, never ending in
/// ".pbenc", which marks this app's own sealed copies, and never named like this app's own
/// unfinished copies, which every walk of a backup skips.
pub(crate) fn file_name(name: &str) -> String {
    file_name_on(name, NameCount::HERE)
}

/// [`file_name`] for a drive that counts a name's length as `count` does.
fn file_name_on(name: &str, count: NameCount) -> String {
    let safe = folder_name(name, count);
    let sealed = format!(".{}", crypt::EXT);
    if safe.to_ascii_lowercase().ends_with(&sealed) {
        safe + "_"
    } else {
        safe
    }
}

/// A phone folder's name as it is saved on this computer: legal on Windows, and never named
/// like this app's own staging folders, which every walk of a backup skips.
fn folder_name(name: &str, count: NameCount) -> String {
    let safe = safe_name_on(name, count);
    if is_staging(&safe) { safe + "_" } else { safe }
}

/// The path in the backup a phone path would get with no clash: `top` (such as "files"), then
/// each folder made legal on Windows, then the file's own name (see [`file_name`]).
pub(crate) fn natural(top: &str, rel: &str) -> String {
    natural_on(top, rel, NameCount::HERE)
}

/// [`natural`] in a backup on a drive that counts a name's length as `count` does
/// ([`crate::disk::name_count`]), so a long name is cut where that drive needs it.
pub(crate) fn natural_on(top: &str, rel: &str, count: NameCount) -> String {
    let mut parts: Vec<&str> = rel.split('/').collect();
    let last = parts.pop().unwrap_or_default();
    let mut out = top.to_string();
    for part in parts {
        out.push('/');
        out += &folder_name(part, count);
    }
    out.push('/');
    out += &file_name_on(last, count);
    out
}

/// `path` with " (n)" before its extension: "a/b.jpg" with 2 is "a/b (2).jpg".
fn numbered(path: &str, n: usize) -> String {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let name = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    };
    if dir.is_empty() {
        name
    } else {
        format!("{dir}/{name}")
    }
}

/// Gives each phone file its path in the backup (paths with `/`, from the backup's folder).
///
/// Windows ignores letter case and `safe_name` can turn two names into one, so two phone files
/// may want the same path; the later one gets " (2)". To keep every choice the same from run to
/// run:
/// - a phone file listed in `renamed.txt` keeps the path given there;
/// - a path given there to another phone file is never handed out, even when that file is gone;
/// - a file already in the backup that `renamed.txt` does not list belongs to the phone file with
///   exactly that name, so a new phone file whose name had to change never takes it.
pub(crate) struct Names {
    /// `renamed.txt` as it was: path in the backup to phone path.
    before: BTreeMap<String, String>,
    /// The same, phone path to path in the backup.
    given: HashMap<String, String>,
    /// Paths in `renamed.txt`, in folded case, to their phone path.
    reserved: HashMap<String, String>,
    /// Files in the backup, in folded case, to their own spelling.
    on_disk: HashMap<String, String>,
    /// Files in the backup, spelled exactly as they are there.
    exact_on_disk: HashSet<String>,
    /// Folders in the backup, in folded case, to their own spelling.
    disk_folders: HashMap<String, String>,
    /// Paths handed out this run, in folded case.
    taken: HashSet<String>,
    /// Folders in the backup, in folded case: those of the files in it and of the paths handed
    /// out or held with [`Names::hold_folders`]. A file never gets a folder's path.
    folders: HashSet<String>,
    /// Files in the backup held for the phone file with exactly their name.
    held: HashSet<String>,
    /// Phone paths listed in this run (when the full listing is known ahead of time), so a
    /// reserved entry whose phone path differs only in capitals can be reused once that path is
    /// gone from the phone.
    held_remotes: HashSet<String>,
    /// True when the drive holding the backup ignores letter case (Windows, FAT, exFAT).
    any_case: bool,
    /// This run's choices for each phone path: (path in the backup, the phone's own name as a
    /// path). A phone that lists one file twice has two choices for it.
    chosen: BTreeMap<String, Vec<(String, String)>>,
    /// The paths of `before`'s entries by their own path in folded case: a path handed out this
    /// run drops the entry it finds there.
    before_by_fold: HashMap<String, Vec<String>>,
    /// The entries of `before` that `renamed.txt` keeps after this run so far: those whose path,
    /// in any letter case, went to no phone file.
    kept: BTreeMap<String, String>,
    /// This run's choices that differ from the phone's own name: path in the backup to phone path.
    renamed_now: BTreeMap<String, String>,
    /// The paths handed out this run, in folded case: those of `chosen`.
    handed: HashSet<String>,
    /// Paths whose entry in `renamed.txt` may have changed since [`Names::saved`].
    touched: BTreeSet<String>,
}

impl Names {
    /// `before` is `renamed.txt`; `on_disk` the files now in the backup, without `.pbenc`.
    pub(crate) fn new<'a>(
        before: BTreeMap<BackupRel, String>,
        on_disk: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let before: BTreeMap<String, String> = before
            .into_iter()
            .map(|(local, remote)| (local.to_string(), remote))
            .collect();
        let mut disk_files: Vec<String> = on_disk.into_iter().map(String::from).collect();
        disk_files.sort();
        let exact_on_disk: HashSet<String> = disk_files.iter().cloned().collect();
        let on_disk: HashMap<String, String> = disk_files
            .iter()
            .map(|p| (fold_case(p), p.clone()))
            .collect();
        let mut disk_folders = HashMap::new();
        let mut folders = HashSet::new();
        for path in &disk_files {
            add_disk_folders(&mut disk_folders, path);
            add_folders(&mut folders, &fold_case(path));
        }
        let mut before_by_fold: HashMap<String, Vec<String>> = HashMap::new();
        for local in before.keys() {
            before_by_fold
                .entry(fold_case(local))
                .or_default()
                .push(local.clone());
        }
        // A phone path with several entries goes on using the last entry whose copy is still in
        // the latest backup, or else the last entry.
        let mut given: HashMap<String, (String, bool)> = HashMap::new();
        for (local, remote) in &before {
            let here = on_disk.contains_key(&fold_case(local));
            match given.get(remote) {
                Some((_, was)) if *was && !here => {}
                _ => {
                    given.insert(remote.clone(), (local.clone(), here));
                }
            }
        }
        let given = given
            .into_iter()
            .map(|(remote, (local, _))| (remote, local))
            .collect();
        Names {
            before_by_fold,
            kept: before.clone(),
            renamed_now: BTreeMap::new(),
            handed: HashSet::new(),
            touched: BTreeSet::new(),
            given,
            reserved: before
                .iter()
                .map(|(local, remote)| (fold_case(local), remote.clone()))
                .collect(),
            on_disk,
            exact_on_disk,
            disk_folders,
            before,
            taken: HashSet::new(),
            folders,
            held: HashSet::new(),
            held_remotes: HashSet::new(),
            any_case: false,
            chosen: BTreeMap::new(),
        }
    }

    /// Marks that the backup sits on a drive that ignores letter case, so a saved entry in
    /// `renamed.txt` with old folder capitals can adopt the file's real spelling on disk.
    pub(crate) fn on_case_blind_drive(&mut self, any_case: bool) {
        self.any_case = any_case;
    }

    /// Notes a phone path present in this run, so a case-only rename back to its natural name
    /// reuses the saved path once the previous spelling is gone from the phone.
    pub(crate) fn hold_remote(&mut self, remote: &str) {
        self.held_remotes.insert(remote.to_string());
    }

    /// Holds the folders of `natural` (a path [`claim`](Names::claim) will be given), so a file
    /// claimed before it never takes one of their paths. Folder names are never numbered, so a
    /// listing holds every folder before it claims any file.
    pub(crate) fn hold_folders(&mut self, natural: &str) {
        add_folders(&mut self.folders, &fold_case(natural));
    }

    /// Adds folders already in the backup, including empty ones, so a new file keeps their
    /// spelling.
    pub(crate) fn seed_folders<'a>(&mut self, dirs: impl IntoIterator<Item = &'a str>) {
        let mut dirs: Vec<&str> = dirs.into_iter().collect();
        dirs.sort();
        for dir in dirs {
            add_dir(&mut self.disk_folders, dir);
            add_dir_folders(&mut self.folders, &fold_case(dir));
        }
    }

    /// Holds a file already in the backup under `own`, the name of a phone file that
    /// [`claim`](Names::claim) will be given, for that phone file: one listed before it whose
    /// name differs only in letter case does not take it.
    pub(crate) fn hold_own(&mut self, own: &str) {
        if self.on_disk.get(&fold_case(own)).is_some_and(|p| p == own) {
            self.held.insert(own.to_string());
        }
    }

    /// The path in the backup for the phone file `remote`. `own` is the phone's name as a path
    /// in the backup (such as "files/x:y/p.jpg"), `natural` the same made legal on Windows.
    pub(crate) fn claim(&mut self, remote: &str, own: &str, natural: &str) -> String {
        if let Some(mut local) = self.given.get(remote).cloned()
            && !self.folders.contains(&fold_case(&local))
            && self.taken.insert(fold_case(&local))
        {
            if !self.exact_on_disk.contains(&local) {
                local = match self
                    .any_case
                    .then(|| self.on_disk.get(&fold_case(&local)))
                    .flatten()
                    .filter(|real| {
                        !self
                            .reserved
                            .get(&fold_case(real))
                            .is_some_and(|r| r != remote)
                    }) {
                    Some(real) => real.clone(),
                    None => self.saved_folders(&local),
                };
            }
            return self.record(remote, local, own);
        }
        for n in 1.. {
            let candidate = match n {
                1 => natural.to_string(),
                n => numbered(natural, n),
            };
            let key = fold_case(&candidate);
            let case_only_reuse = self.reserved.get(&key).is_some_and(|r| {
                r != remote
                    && !self.held_remotes.is_empty()
                    && fold_case(r) == fold_case(remote)
                    && !self.held_remotes.contains(r)
            });
            let reserved_for_other =
                !case_only_reuse && self.reserved.get(&key).is_some_and(|r| r != remote);
            let unlisted_file = self
                .on_disk
                .get(&key)
                .filter(|_| case_only_reuse || !self.reserved.contains_key(&key));
            // Only the phone file with exactly this name may take a file renamed.txt does not
            // list, or one with this name in other letter case when the phone has no such file.
            let its_own = candidate == own
                && unlisted_file.is_none_or(|had| had == own || !self.held.contains(had));
            if self.taken.contains(&key)
                || self.folders.contains(&key)
                || reserved_for_other
                || (unlisted_file.is_some() && !its_own)
            {
                continue;
            }
            self.taken.insert(key);
            // A phone file renamed in letter case only keeps the spelling already in the backup.
            let local = match unlisted_file {
                Some(local) => local.clone(),
                None => self.saved_folders(&candidate),
            };
            return self.record(remote, local, own);
        }
        unreachable!("1.. never ends")
    }

    /// `candidate` with its deepest folder prefix already in the backup spelled as it is there.
    fn saved_folders(&self, candidate: &str) -> String {
        let mut at = candidate;
        while let Some((dir, _)) = at.rsplit_once('/') {
            if let Some(real) = self.disk_folders.get(&fold_case(dir)) {
                return format!("{real}{}", &candidate[dir.len()..]);
            }
            at = dir;
        }
        candidate.to_string()
    }

    fn record(&mut self, remote: &str, local: String, own: &str) -> String {
        let folded = fold_case(&local);
        add_disk_folders(&mut self.disk_folders, &local);
        add_folders(&mut self.folders, &folded);
        if let Some(choices) = self.chosen.get_mut(remote) {
            // A phone file named twice in one run, which a phone that lists a file twice can
            // cause: both paths keep an entry for it, and the list is worked out again whole.
            choices.push((local.clone(), own.to_string()));
            self.touched.insert(local.clone());
            self.touched.extend(self.kept.keys().cloned());
            self.touched.extend(self.renamed_now.keys().cloned());
            self.handed = self
                .chosen
                .values()
                .flatten()
                .map(|(l, _)| fold_case(l))
                .collect();
            self.renamed_now = self
                .chosen
                .iter()
                .flat_map(|(remote, choices)| {
                    choices
                        .iter()
                        .filter(|(l, own)| l != own)
                        .map(move |(l, _)| (l.clone(), remote.clone()))
                })
                .collect();
            self.kept = self
                .before
                .iter()
                .filter(|(l, _)| !self.handed.contains(&fold_case(l)))
                .map(|(l, r)| (l.clone(), r.clone()))
                .collect();
            self.touched.extend(
                self.before
                    .keys()
                    .filter(|l| !self.kept.contains_key(*l))
                    .cloned(),
            );
            self.touched.extend(self.renamed_now.keys().cloned());
        } else {
            // Only the path handed out now loses the entry that had it, in any letter case.
            if let Some(list) = self.before_by_fold.get(&folded) {
                for l in list {
                    if self.kept.remove(l).is_some() {
                        self.touched.insert(l.clone());
                    }
                }
            }
            self.handed.insert(folded);
            self.chosen
                .insert(remote.to_string(), vec![(local.clone(), own.to_string())]);
        }
        if local != own {
            self.renamed_now.insert(local.clone(), remote.to_string());
            self.touched.insert(local.clone());
        }
        local
    }

    /// `renamed.txt` after this run: the entries of phone files named this run are replaced by
    /// their new choice (none when the backup uses the phone's own name), an entry whose path went
    /// to another phone file is dropped, and the rest are kept, so a file the phone no longer has
    /// still goes back under its real name.
    pub(crate) fn renamed(&self) -> BTreeMap<String, String> {
        let mut map = self.kept.clone();
        map.extend(self.renamed_now.iter().map(|(l, r)| (l.clone(), r.clone())));
        map
    }

    /// The entries of `renamed.txt` that may have changed since [`Names::saved`]: each path,
    /// with its phone path now, or None when it has no entry any more. Only the paths named
    /// since are looked at, so this costs nothing for a run that renames nothing.
    pub(crate) fn changes(&self) -> Vec<(&str, Option<&str>)> {
        self.touched
            .iter()
            .map(|l| {
                let now = self.renamed_now.get(l).or_else(|| self.kept.get(l));
                (l.as_str(), now.map(String::as_str))
            })
            .collect()
    }

    /// The [`changes`](Names::changes) are saved: none is listed again.
    pub(crate) fn saved(&mut self) {
        self.touched.clear();
    }
}

/// Remembers each folder prefix of `path` as it is spelled on disk, the first spelling kept.
fn add_disk_folders(disk_folders: &mut HashMap<String, String>, path: &str) {
    let mut at = path;
    while let Some((dir, _)) = at.rsplit_once('/') {
        disk_folders
            .entry(fold_case(dir))
            .or_insert_with(|| dir.to_string());
        at = dir;
    }
}

/// Remembers `dir` and each parent folder as spelled on disk, the first spelling kept.
fn add_dir(disk_folders: &mut HashMap<String, String>, dir: &str) {
    let mut at = dir;
    loop {
        disk_folders
            .entry(fold_case(at))
            .or_insert_with(|| at.to_string());
        match at.rsplit_once('/') {
            Some((parent, _)) => at = parent,
            None => break,
        }
    }
}

/// Adds `dir` (a folder path with `/`, in folded case) and each parent to `folders`.
fn add_dir_folders(folders: &mut HashSet<String>, dir: &str) {
    let mut at = dir;
    loop {
        folders.insert(at.to_string());
        match at.rsplit_once('/') {
            Some((parent, _)) => at = parent,
            None => break,
        }
    }
}

/// Adds each folder of `path` (a path with `/`) to `folders`: "a/b/c.jpg" adds "a" and "a/b".
fn add_folders(folders: &mut HashSet<String>, path: &str) {
    let mut at = path;
    while let Some((dir, _)) = at.rsplit_once('/') {
        if !folders.insert(dir.to_string()) {
            break;
        }
        at = dir;
    }
}

/// `path`, or `path` with " (2)", " (3)"... when `seen` already holds it in any letter case.
/// Only the last part of the path changes, so the path stays spelled as a folder listing spells
/// it.
pub(crate) fn unclashed(seen: &mut HashSet<String>, path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut n: usize = 1;
    let mut local = path.to_path_buf();
    while !seen.insert(fold_case(&local.to_string_lossy())) {
        n = n.saturating_add(1);
        local = path.with_file_name(numbered(&name, n));
    }
    local
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::checksums::{names_in, names_text};
    use crate::disk::{odd, same_on_windows};
    use proptest::prelude::*;
    use std::collections::BTreeSet;

    /// What one phone file is called by a backup run, and what the backup holds after it.
    struct Ran {
        paths: BTreeMap<String, String>,
        list: String,
        on_disk: BTreeSet<String>,
    }

    /// One backup of the phone files `rels`, after the run `before`: names them as a listing
    /// does, and reads and saves the list of renamed files as a backup does.
    fn next_run(before: &Ran, rels: &BTreeSet<String>) -> Ran {
        let (renamed, bad) = names_in(&before.list);
        assert_eq!(bad, 0, "{:?}", before.list);
        // The list as a File transfer backup's journal keeps it, a change at a time.
        let mut journaled: BTreeMap<String, String> = renamed
            .iter()
            .map(|(l, r)| (l.to_string(), r.clone()))
            .collect();
        let mut names = Names::new(renamed, before.on_disk.iter().map(String::as_str));
        for rel in rels {
            names.hold_folders(&natural("files", rel));
            names.hold_own(&format!("files/{rel}"));
        }
        let paths: BTreeMap<String, String> = rels
            .iter()
            .map(|rel| {
                let own = format!("files/{rel}");
                let local = names.claim(&format!("/sdcard/{rel}"), &own, &natural("files", rel));
                for (l, r) in names.changes() {
                    match r {
                        Some(r) => journaled.insert(l.to_string(), r.to_string()),
                        None => journaled.remove(l),
                    };
                }
                names.saved();
                (rel.clone(), local)
            })
            .collect();
        assert_eq!(names.renamed(), renamed_whole(&names));
        assert_eq!(journaled, names.renamed());
        let mut on_disk = before.on_disk.clone();
        on_disk.extend(paths.values().cloned());
        Ran {
            paths,
            list: names_text(&names.renamed()),
            on_disk,
        }
    }

    /// [`Names::renamed`] worked out from the run's choices whole, as versions before 2.1.1 did
    /// for each folder.
    fn renamed_whole(names: &Names) -> BTreeMap<String, String> {
        let handed_out: HashSet<String> = names
            .chosen
            .values()
            .flatten()
            .map(|(local, _)| fold_case(local))
            .collect();
        let mut map: BTreeMap<String, String> = names
            .before
            .iter()
            .filter(|(local, _)| !handed_out.contains(&fold_case(local)))
            .map(|(l, r)| (l.clone(), r.clone()))
            .collect();
        for (remote, choices) in &names.chosen {
            for (local, own) in choices {
                if local != own {
                    map.insert(local.clone(), remote.clone());
                }
            }
        }
        map
    }

    #[test]
    fn a_phone_file_named_twice_keeps_the_list_as_a_whole_reckoning_does() {
        let before = BTreeMap::from([
            (BackupRel::fixed("files/a_b.jpg"), "/sdcard/a:b.jpg".into()),
            (BackupRel::fixed("files/C.jpg"), "/sdcard/gone.jpg".into()),
        ]);
        let mut names = Names::new(before, ["files/a_b.jpg", "files/C.jpg"]);
        names.claim("/sdcard/a:b.jpg", "files/a:b.jpg", "files/a_b.jpg");
        names.claim("/sdcard/c.jpg", "files/c.jpg", "files/c.jpg");
        assert_eq!(names.renamed(), renamed_whole(&names));
        names.saved();

        names.claim("/sdcard/a:b.jpg", "files/a:b.jpg", "files/a_b.jpg");

        assert_eq!(names.renamed(), renamed_whole(&names));
        assert!(!names.changes().is_empty());
    }

    #[test]
    fn a_file_listed_twice_keeps_both_paths_named_in_the_list_changes_and_journal() {
        let mut names = names(&[], &[]);
        let mut journaled: BTreeMap<String, String> = BTreeMap::new();
        let mut noted = |names: &mut Names| {
            let mut changed = false;
            for (local, remote) in names.changes() {
                changed = true;
                match remote {
                    Some(remote) => {
                        journaled.insert(local.to_string(), remote.to_string());
                    }
                    None => {
                        journaled.remove(local);
                    }
                }
            }
            names.saved();
            changed
        };
        let phone = "/sdcard/Docs/C:.txt";
        let own = "files/Docs/C:.txt";
        let natural = "files/Docs/C_.txt";
        let first = names.claim(phone, own, natural);
        assert!(noted(&mut names));
        let second = names.claim(phone, own, natural);
        assert!(noted(&mut names));

        assert_eq!(first, natural);
        assert_eq!(second, "files/Docs/C_ (2).txt");
        let map = names.renamed();
        assert_eq!(map["files/Docs/C_.txt"].as_str(), phone);
        assert_eq!(map["files/Docs/C_ (2).txt"].as_str(), phone);
        assert_eq!(map, renamed_whole(&names));
        assert_eq!(journaled, map);
    }

    #[test]
    fn a_file_listed_twice_under_the_phones_own_name_needs_one_entry_only() {
        let mut names = names(&[], &[]);
        let phone = "/sdcard/Docs/plain.txt";
        let own = "files/Docs/plain.txt";
        let natural = "files/Docs/plain.txt";

        let first = names.claim(phone, own, natural);
        let second = names.claim(phone, own, natural);

        assert_eq!(first, own);
        assert_eq!(second, "files/Docs/plain (2).txt");
        let map = names.renamed();
        assert!(!map.contains_key(own));
        assert_eq!(map["files/Docs/plain (2).txt"].as_str(), phone);
        assert_eq!(map, renamed_whole(&names));
    }

    #[test]
    fn the_next_backup_after_a_file_was_listed_twice_finds_its_copy_and_keeps_both_names() {
        let mut first = names(&[], &[]);
        let phone = "/sdcard/Docs/C:.txt";
        let own = "files/Docs/C:.txt";
        let natural = "files/Docs/C_.txt";
        let got = [
            first.claim(phone, own, natural),
            first.claim(phone, own, natural),
        ];
        let list = names_text(&first.renamed());
        let on_disk = got.iter().map(String::as_str);
        let (before, bad) = names_in(&list);
        assert_eq!(bad, 0);

        let mut next = Names::new(before, on_disk);
        let found = next.claim(phone, own, natural);

        assert!(got.contains(&found), "{found} vs {got:?}");
        assert_eq!(next.renamed(), first.renamed());
        assert_eq!(next.renamed(), renamed_whole(&next));
    }

    #[test]
    fn a_phone_file_named_again_uses_its_copy_in_the_latest_backup_and_keeps_an_older_entry() {
        let phone = "/sdcard/Docs/a:b.txt";
        let old = "files/Docs/a_b.txt";
        let latest = "files/Docs/a_b (2).txt";
        let before = BTreeMap::from([
            (BackupRel::new(old).unwrap(), phone.to_string()),
            (BackupRel::new(latest).unwrap(), phone.to_string()),
        ]);
        let mut names = Names::new(before, [latest]);

        let got = names.claim(phone, "files/Docs/a:b.txt", "files/Docs/a_b.txt");

        assert_eq!(got, latest);
        let map = names.renamed();
        assert_eq!(map[old].as_str(), phone);
        assert_eq!(map[latest].as_str(), phone);
        assert_eq!(map, renamed_whole(&names));
    }

    /// True when `path` is one of the folders of `file`, as Windows reads both.
    fn is_folder_of(path: &str, file: &str) -> bool {
        file.match_indices('/')
            .any(|(at, _)| same_on_windows(&file[..at], path))
    }

    /// The rules every run keeps: each name is one Windows and Linux can create, no two are one
    /// file to Windows, none is another's folder, and the list gives each file its phone name back.
    fn check_names(ran: &Ran) -> Result<(), TestCaseError> {
        let (renamed, _) = names_in(&ran.list);
        let all: Vec<(&String, &String)> = ran.paths.iter().collect();
        for (n, (rel, local)) in all.iter().enumerate() {
            prop_assert!(BackupRel::new(local).is_some(), "{rel:?} went to {local:?}");
            for part in local.split('/') {
                prop_assert!(part.encode_utf16().count() <= 255, "{part:?} is too long");
                // Linux drives count bytes.
                #[cfg(target_os = "linux")]
                prop_assert!(part.len() <= 255, "{part:?} is too long in bytes");
            }
            prop_assert!(!local.to_lowercase().ends_with(".pbenc"));
            for (other_rel, other) in &all[n + 1..] {
                prop_assert!(
                    !same_on_windows(local, other)
                        && !is_folder_of(local, other)
                        && !is_folder_of(other, local),
                    "{rel:?} and {other_rel:?} went to {local:?} and {other:?}"
                );
            }
            let real = match renamed.get(local.as_str()) {
                Some(remote) => remote.clone(),
                None => local.replacen("files/", "/sdcard/", 1),
            };
            prop_assert_eq!(real, format!("/sdcard/{rel}"));
        }
        Ok(())
    }

    /// `path`, or another that could end up in its place: in capitals, in small letters, as
    /// Windows keeps it, or named as the next one after a clash.
    fn twin(path: &str, kind: usize) -> String {
        match kind {
            0 => path.chars().flat_map(char::to_uppercase).collect(),
            1 => path.chars().flat_map(char::to_lowercase).collect(),
            2 => natural("", path).split_off(1),
            3 => numbered(path, 2),
            _ => path.to_string(),
        }
    }

    /// Files on a phone, some with a twin: a name is a file or a folder, never both.
    fn phone_files() -> impl Strategy<Value = BTreeSet<String>> {
        proptest::collection::vec((odd::path(), 0usize..6), 1..6).prop_map(|made| {
            let rels: BTreeSet<String> = made
                .iter()
                .flat_map(|(path, kind)| [path.clone(), twin(path, *kind)])
                .collect();
            rels.iter()
                .filter(|rel| !rels.iter().any(|r| r.starts_with(&format!("{rel}/"))))
                .cloned()
                .collect()
        })
    }

    /// The first backup of some of the files, then one of them all, then some, then all again.
    fn names_hold(rels: &BTreeSet<String>, some: &[bool]) -> Result<(), TestCaseError> {
        let part: BTreeSet<String> = rels
            .iter()
            .zip(some.iter().cycle())
            .filter(|(_, pick)| **pick)
            .map(|(rel, _)| rel.clone())
            .collect();
        let empty = Ran {
            paths: BTreeMap::new(),
            list: String::new(),
            on_disk: BTreeSet::new(),
        };
        let first = next_run(&empty, &part);
        check_names(&first)?;
        let all = next_run(&first, rels);
        check_names(&all)?;
        for (rel, local) in &first.paths {
            // Only a folder new on the phone takes a file's path: folders are never numbered.
            // The app may take two letters for one that Windows tells apart (ß and ẞ), never
            // the other way round.
            let (local_folded, folded) = (fold_case(local), |r| fold_case(&natural("files", r)));
            if !rels.iter().any(|r| is_folder_of(&local_folded, &folded(r))) {
                prop_assert_eq!(&all.paths[rel], local);
            }
        }
        let fewer = next_run(&all, &part);
        check_names(&fewer)?;
        for (rel, local) in &fewer.paths {
            prop_assert_eq!(&all.paths[rel], local);
        }
        let again = next_run(&fewer, rels);
        prop_assert_eq!(&again.paths, &all.paths);
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]
        #[test]
        fn every_phone_file_gets_its_own_windows_name_and_keeps_it(
            rels in phone_files(),
            some in proptest::collection::vec(any::<bool>(), 1..10),
        ) {
            names_hold(&rels, &some)?;
        }
    }

    mod many {
        use super::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(100_000))]
            #[test]
            #[ignore = "100,000 cases: run with cargo full"]
            fn every_phone_file_gets_its_own_windows_name_and_keeps_it(
                rels in phone_files(),
                some in proptest::collection::vec(any::<bool>(), 1..10),
            ) {
                names_hold(&rels, &some)?;
            }
        }
    }

    fn names(before: &[(&str, &str)], on_disk: &[&str]) -> Names {
        let before = before
            .iter()
            .map(|(l, r)| (BackupRel::new(l).unwrap(), r.to_string()))
            .collect();
        Names::new(before, on_disk.iter().copied())
    }

    /// Claims each phone path under "/sdcard" as a run does, in sorted order.
    fn run(names: &mut Names, remotes: &[&str]) -> Vec<String> {
        let mut sorted = remotes.to_vec();
        sorted.sort();
        sorted
            .iter()
            .map(|r| {
                let rel = r.strip_prefix("/sdcard/").unwrap();
                names.claim(r, &format!("files/{rel}"), &natural("files", rel))
            })
            .collect()
    }

    #[test]
    fn makes_phone_names_legal_and_never_sealed_looking() {
        assert_eq!(natural("files", "a:b/c?.jpg"), "files/a_b/c_.jpg");
        assert_eq!(natural("files", "x.pbenc"), "files/x.pbenc_");
        assert_eq!(
            natural("sdcard_1", "Docs/CON.txt"),
            "sdcard_1/Docs/_CON.txt"
        );
        assert_eq!(file_name("Notes.PBENC"), "Notes.PBENC_");
    }

    #[test]
    fn a_file_and_a_folder_with_the_same_windows_name_are_kept_apart() {
        // The folder's file is claimed first.
        let mut n = names(&[], &[]);
        let got = run(&mut n, &["/sdcard/a:b/x.jpg", "/sdcard/a_b"]);
        assert_eq!(got, ["files/a_b/x.jpg", "files/a_b (2)"]);

        // The file is claimed first: the listing holds the folders before it claims.
        let mut n = names(&[], &[]);
        for rel in ["a?b", "a_b/x.jpg"] {
            n.hold_folders(&natural("files", rel));
        }
        let got = run(&mut n, &["/sdcard/a?b", "/sdcard/a_b/x.jpg"]);
        assert_eq!(got, ["files/a_b (2)", "files/a_b/x.jpg"]);

        // A folder already in the backup.
        let mut n = names(&[], &["files/A_B/old.jpg"]);
        assert_eq!(run(&mut n, &["/sdcard/a_b"]), ["files/a_b (2)"]);
    }

    #[test]
    fn a_phone_file_named_like_a_staging_copy_is_saved_under_a_safe_name() {
        let saved = natural("files", "Notes/.phone-backup-notes.part");

        assert_eq!(saved, "files/Notes/.phone-backup-notes.part_");
        assert!(!is_staging(saved.rsplit('/').next().unwrap()));
    }

    #[test]
    fn a_phone_folder_named_like_a_staging_folder_is_saved_under_a_safe_name() {
        let saved = natural("files", ".Phone-Backup-x.PART/a.jpg");

        assert_eq!(saved, "files/.Phone-Backup-x.PART_/a.jpg");
    }

    #[test]
    fn a_staging_named_file_keeps_its_real_name_in_the_rename_list() {
        let mut n = names(&[], &[]);

        let got = run(&mut n, &["/sdcard/.phone-backup-1-0.part"]);

        assert_eq!(got, ["files/.phone-backup-1-0.part_"]);
        assert_eq!(
            n.renamed()["files/.phone-backup-1-0.part_"],
            "/sdcard/.phone-backup-1-0.part"
        );
    }

    #[test]
    fn numbers_clashes_before_the_extension() {
        assert_eq!(numbered("x/IMG.jpg", 2), "x/IMG (2).jpg");
        assert_eq!(numbered("x/notes", 3), "x/notes (3)");
        assert_eq!(numbered("x/.hidden", 2), "x/.hidden (2)");
    }

    #[test]
    fn later_names_that_clash_get_a_number() {
        let mut n = names(&[], &[]);
        let got = run(
            &mut n,
            &[
                "/sdcard/x/IMG.jpg",
                "/sdcard/x/img.JPG",
                "/sdcard/x/img.jpg",
            ],
        );
        assert_eq!(
            got,
            [
                "files/x/IMG.jpg",
                "files/x/img (2).JPG",
                "files/x/img (3).jpg"
            ]
        );
    }

    #[test]
    fn a_file_keeps_its_path_when_other_files_are_not_listed() {
        // First run: both phone folders end up in the backup's folder x_y.
        let mut first = names(&[], &[]);
        run(&mut first, &["/sdcard/x:y/p.jpg", "/sdcard/x_y/p.jpg"]);
        let map = first.renamed();
        assert_eq!(map["files/x_y/p.jpg"], "/sdcard/x:y/p.jpg");
        assert_eq!(map["files/x_y/p (2).jpg"], "/sdcard/x_y/p.jpg");

        // Later, x:y is gone from the phone: x_y keeps its " (2)" and x:y's copy keeps its name.
        let mut later = names(
            &map.iter()
                .map(|(l, r)| (l.as_str(), r.as_str()))
                .collect::<Vec<_>>(),
            &["files/x_y/p.jpg", "files/x_y/p (2).jpg"],
        );
        assert_eq!(
            run(&mut later, &["/sdcard/x_y/p.jpg"]),
            ["files/x_y/p (2).jpg"]
        );
        assert_eq!(later.renamed(), map);
    }

    #[test]
    fn a_new_renamed_file_never_takes_a_file_already_saved() {
        // x_y/p.jpg was saved under its own name; then the phone gets x:y/p.jpg.
        let mut n = names(&[], &["files/x_y/p.jpg"]);
        let got = run(&mut n, &["/sdcard/x:y/p.jpg", "/sdcard/x_y/p.jpg"]);
        assert_eq!(got, ["files/x_y/p (2).jpg", "files/x_y/p.jpg"]);
        let map = n.renamed();
        assert_eq!(map.len(), 1);
        assert_eq!(map["files/x_y/p (2).jpg"], "/sdcard/x:y/p.jpg");
    }

    #[test]
    fn a_name_that_is_now_the_phones_own_leaves_the_list() {
        let mut n = names(&[("files/Docs/_CON.txt", "/sdcard/Docs/CON.txt")], &[]);
        run(&mut n, &["/sdcard/Docs/CON.txt"]);
        assert_eq!(n.renamed()["files/Docs/_CON.txt"], "/sdcard/Docs/CON.txt");
        let mut plain = names(&[("files/Docs/x.txt", "/sdcard/Docs/x.txt")], &[]);
        run(&mut plain, &["/sdcard/Docs/x.txt"]);
        assert!(plain.renamed().is_empty());
    }

    #[test]
    fn a_new_file_in_an_existing_folder_keeps_the_folders_saved_spelling() {
        let mut n = names(&[], &["files/DCIM/Camera/a.jpg"]);

        let got = run(&mut n, &["/sdcard/DCIM/camera/New/b.jpg"]);

        assert_eq!(got, ["files/DCIM/Camera/New/b.jpg"]);
        assert_eq!(
            n.renamed()["files/DCIM/Camera/New/b.jpg"],
            "/sdcard/DCIM/camera/New/b.jpg"
        );
    }

    #[test]
    fn a_file_renamed_in_letter_case_keeps_the_saved_spelling() {
        let mut n = names(&[], &["files/DCIM/IMG.JPG"]);
        assert_eq!(
            run(&mut n, &["/sdcard/DCIM/img.jpg"]),
            ["files/DCIM/IMG.JPG"]
        );
        // The real name goes back to the phone on a restore.
        assert_eq!(n.renamed()["files/DCIM/IMG.JPG"], "/sdcard/DCIM/img.jpg");
    }

    #[test]
    fn a_new_file_never_takes_the_copy_of_one_whose_name_differs_only_in_case() {
        // img.jpg was backed up before; IMG.jpg is new beside it, and sorts first.
        let mut n = names(&[], &["files/img.jpg"]);
        for own in ["files/IMG.jpg", "files/img.jpg"] {
            n.hold_own(own);
        }

        let got = run(&mut n, &["/sdcard/IMG.jpg", "/sdcard/img.jpg"]);

        assert_eq!(got, ["files/IMG (2).jpg", "files/img.jpg"]);
    }

    #[test]
    fn a_long_name_numbered_back_to_itself_keeps_its_path() {
        // Cut to what Windows can hold, the second name is the first one, and with a number
        // for the clash it is itself again.
        let long = "a".repeat(240);
        let (one, two) = (format!("/sdcard/{long}"), format!("/sdcard/{long} (2)"));
        let files = [one.as_str(), two.as_str()];
        let mut first = names(&[], &[]);
        let got = run(&mut first, &files);
        assert_eq!(got[1], format!("files/{long} (2)"));
        assert!(first.renamed().is_empty());

        let mut next = names(&[], &[&got[0], &got[1]]);

        assert_eq!(run(&mut next, &files), got);
    }

    #[test]
    fn two_greek_names_windows_takes_for_one_get_their_own_paths() {
        let mut n = names(&[], &[]);

        let got = run(&mut n, &["/sdcard/ΟΔΟΣ", "/sdcard/οδοσ"]);

        assert_eq!(got, ["files/ΟΔΟΣ", "files/οδοσ (2)"]);
    }

    #[test]
    fn unclashed_numbers_any_path() {
        let mut seen = HashSet::new();
        let root = Path::new("root");
        let a = unclashed(&mut seen, &root.join("storage_SD"));
        let b = unclashed(&mut seen, &root.join("storage_sd"));
        let c = unclashed(&mut seen, &root.join("base.apk"));
        let d = unclashed(&mut seen, &root.join("BASE.apk"));
        assert_eq!(a, root.join("storage_SD"));
        assert_eq!(b, root.join("storage_sd (2)"));
        assert_eq!(c, root.join("base.apk"));
        assert_eq!(d, root.join("BASE (2).apk"));
    }
}
