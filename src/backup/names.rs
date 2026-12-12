//! Where each phone file goes in the backup. A phone file keeps the same path in the backup on
//! every run, whatever was picked, so its older copies and its entry in `renamed.txt` stay its own.

use crate::disk::{BackupRel, fold_case, is_staging, safe_name};
use crate::password::crypt;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A phone file's name as it is saved on this computer: legal on Windows, never ending in
/// ".pbenc", which marks this app's own sealed copies, and never named like this app's own
/// unfinished copies, which every walk of a backup skips.
pub(crate) fn file_name(name: &str) -> String {
    let safe = folder_name(name);
    let sealed = format!(".{}", crypt::EXT);
    if safe.to_ascii_lowercase().ends_with(&sealed) {
        safe + "_"
    } else {
        safe
    }
}

/// A phone folder's name as it is saved on this computer: legal on Windows, and never named
/// like this app's own staging folders, which every walk of a backup skips.
fn folder_name(name: &str) -> String {
    let safe = safe_name(name);
    if is_staging(&safe) { safe + "_" } else { safe }
}

/// The path in the backup a phone path would get with no clash: `top` (such as "files"), then
/// each folder made legal on Windows, then the file's own name (see [`file_name`]).
pub(crate) fn natural(top: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = rel.split('/').collect();
    let last = parts.pop().unwrap_or_default();
    let mut out = top.to_string();
    for part in parts {
        out.push('/');
        out += &folder_name(part);
    }
    out.push('/');
    out += &file_name(last);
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
    /// Paths handed out this run, in folded case.
    taken: HashSet<String>,
    /// Folders in the backup, in folded case: those of the files in it and of the paths handed
    /// out or held with [`Names::hold_folders`]. A file never gets a folder's path.
    folders: HashSet<String>,
    /// Files in the backup held for the phone file with exactly their name.
    held: HashSet<String>,
    /// This run's choices: phone path to (path in the backup, the phone's own name as a path).
    chosen: BTreeMap<String, (String, String)>,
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
        let on_disk: HashMap<String, String> = on_disk
            .into_iter()
            .map(|p| (fold_case(p), p.to_string()))
            .collect();
        let mut folders = HashSet::new();
        for path in on_disk.keys() {
            add_folders(&mut folders, path);
        }
        Names {
            given: before
                .iter()
                .map(|(local, remote)| (remote.clone(), local.clone()))
                .collect(),
            reserved: before
                .iter()
                .map(|(local, remote)| (fold_case(local), remote.clone()))
                .collect(),
            on_disk,
            before,
            taken: HashSet::new(),
            folders,
            held: HashSet::new(),
            chosen: BTreeMap::new(),
        }
    }

    /// Holds the folders of `natural` (a path [`claim`](Names::claim) will be given), so a file
    /// claimed before it never takes one of their paths. Folder names are never numbered, so a
    /// listing holds every folder before it claims any file.
    pub(crate) fn hold_folders(&mut self, natural: &str) {
        add_folders(&mut self.folders, &fold_case(natural));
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
        if let Some(local) = self.given.get(remote).cloned()
            && !self.folders.contains(&fold_case(&local))
            && self.taken.insert(fold_case(&local))
        {
            return self.record(remote, local, own);
        }
        for n in 1.. {
            let candidate = match n {
                1 => natural.to_string(),
                n => numbered(natural, n),
            };
            let key = fold_case(&candidate);
            let reserved_for_other = self.reserved.get(&key).is_some_and(|r| r != remote);
            let unlisted_file = self
                .on_disk
                .get(&key)
                .filter(|_| !self.reserved.contains_key(&key));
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
            let local = unlisted_file.cloned().unwrap_or(candidate);
            return self.record(remote, local, own);
        }
        unreachable!("1.. never ends")
    }

    fn record(&mut self, remote: &str, local: String, own: &str) -> String {
        add_folders(&mut self.folders, &fold_case(&local));
        self.chosen
            .insert(remote.to_string(), (local.clone(), own.to_string()));
        local
    }

    /// `renamed.txt` after this run: the entries of phone files named this run are replaced by
    /// their new choice (none when the backup uses the phone's own name), an entry whose path went
    /// to another phone file is dropped, and the rest are kept, so a file the phone no longer has
    /// still goes back under its real name.
    pub(crate) fn renamed(&self) -> BTreeMap<String, String> {
        let handed_out: HashSet<String> = self
            .chosen
            .values()
            .map(|(local, _)| fold_case(local))
            .collect();
        let mut map: BTreeMap<String, String> = self
            .before
            .iter()
            .filter(|(local, remote)| {
                !self.chosen.contains_key(*remote) && !handed_out.contains(&fold_case(local))
            })
            .map(|(l, r)| (l.clone(), r.clone()))
            .collect();
        for (remote, (local, own)) in &self.chosen {
            if local != own {
                map.insert(local.clone(), remote.clone());
            }
        }
        map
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
