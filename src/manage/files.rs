//! The phone's files from this computer: listed once into a tree to browse, copied both ways,
//! renamed, moved, put in new folders and deleted, only in shared storage and on SD cards.

use crate::backup::{PhoneFile, phone_files};
use crate::disk;
use crate::job::{Msg, stopped};
use crate::phone::{Device, sh_quote, step_lines};
use crate::restore::rescan;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// One entry of a folder on the Phone page: a file, or a folder with the files below it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    /// The whole path on the phone.
    pub path: String,
    pub folder: bool,
    /// A folder's size is that of every file below it.
    pub size: u64,
    /// Seconds since 1970; a folder's is its newest file's.
    pub mtime: i64,
    /// Files below a folder; 1 for a file.
    pub files: usize,
}

/// What the phone holds, as listed once: every file with its size and time, and the folder each
/// storage starts at. A change made from this computer is put in at once, so the page does not
/// have to list the phone again.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub(super) roots: Vec<String>,
    pub(super) files: BTreeMap<String, (u64, i64)>,
    /// Folders known to be there though no file may be in them, such as one just made.
    pub(super) empty: BTreeSet<String>,
    /// Caches and files still being saved, with their sizes: never browsed, but in the way of
    /// calling a folder empty.
    pub(super) left_out: BTreeMap<String, u64>,
}

impl Tree {
    /// Lists the phone. Only reads.
    pub fn read(phone: &dyn Device) -> Result<Tree, String> {
        let listed = phone_files(phone)?;
        let mut tree = Tree::of(listed.roots, listed.files);
        tree.leave_out(listed.left_out);
        super::space::add_folders(phone, &mut tree);
        Ok(tree)
    }

    /// A tree of `files` under the storages `roots`.
    pub fn of(roots: Vec<String>, files: Vec<PhoneFile>) -> Tree {
        Tree {
            roots,
            files: files
                .into_iter()
                .map(|f| (f.path, (f.size, f.mtime)))
                .collect(),
            empty: BTreeSet::new(),
            left_out: BTreeMap::new(),
        }
    }

    /// Notes the files a backup leaves out, such as caches.
    pub fn leave_out(&mut self, files: Vec<PhoneFile>) {
        self.left_out
            .extend(files.into_iter().map(|f| (f.path, f.size)));
    }

    /// Where each storage starts: "/sdcard" first, then each SD card.
    pub fn roots(&self) -> &[String] {
        &self.roots
    }

    /// What the folder `dir` holds: folders first, then files, each by name ignoring case.
    pub fn items(&self, dir: &str) -> Vec<Item> {
        let under = format!("{}/", dir.trim_end_matches('/'));
        let mut folders: BTreeMap<String, Item> = BTreeMap::new();
        let mut files = Vec::new();
        for (path, &(size, mtime)) in self.files.range(under.clone()..) {
            let Some(rest) = path.strip_prefix(&under) else {
                break;
            };
            match rest.split_once('/') {
                None => files.push(Item {
                    name: rest.to_string(),
                    path: path.clone(),
                    folder: false,
                    size,
                    mtime,
                    files: 1,
                }),
                Some((name, _)) => {
                    let item = folders.entry(name.to_string()).or_insert_with(|| Item {
                        name: name.to_string(),
                        path: format!("{under}{name}"),
                        folder: true,
                        size: 0,
                        mtime: 0,
                        files: 0,
                    });
                    item.size = item.size.saturating_add(size);
                    item.mtime = item.mtime.max(mtime);
                    item.files += 1;
                }
            }
        }
        for path in &self.empty {
            if let Some(name) = path.strip_prefix(&under).filter(|n| !n.contains('/')) {
                folders.entry(name.to_string()).or_insert_with(|| Item {
                    name: name.to_string(),
                    path: path.clone(),
                    folder: true,
                    size: 0,
                    mtime: 0,
                    files: 0,
                });
            }
        }
        let by_name = |a: &Item, b: &Item| a.name.to_lowercase().cmp(&b.name.to_lowercase());
        let mut out: Vec<Item> = folders.into_values().collect();
        out.sort_by(by_name);
        files.sort_by(by_name);
        out.extend(files);
        out
    }

    /// Every file `paths` name, a folder by the files below it: (path, size, time), each once.
    pub fn files_of(&self, paths: &[String]) -> Vec<PhoneFile> {
        let mut out = BTreeMap::new();
        for path in paths {
            if let Some(&(size, mtime)) = self.files.get(path) {
                out.insert(path.clone(), (size, mtime));
            }
            let under = format!("{}/", path.trim_end_matches('/'));
            for (p, &v) in self.files.range(under.clone()..) {
                if !p.starts_with(&under) {
                    break;
                }
                out.insert(p.clone(), v);
            }
        }
        out.into_iter()
            .map(|(path, (size, mtime))| PhoneFile { path, size, mtime })
            .collect()
    }

    /// True when a file or folder is at `path`.
    pub fn has(&self, path: &str) -> bool {
        let under = format!("{path}/");
        self.files.contains_key(path)
            || self.empty.contains(path)
            || self
                .files
                .range(under.clone()..)
                .next()
                .is_some_and(|(p, _)| p.starts_with(&under))
            || self.empty.iter().any(|d| d.starts_with(&under))
    }

    /// Takes `path`, a file or a folder with all below it, out of the tree. The folder it was in
    /// stays, even when nothing is left in it.
    pub(super) fn forget(&mut self, path: &str) {
        let under = format!("{path}/");
        self.files
            .retain(|p, _| p != path && !p.starts_with(&under));
        self.left_out.retain(|p, _| !p.starts_with(&under));
        self.empty.retain(|p| p != path && !p.starts_with(&under));
        if let Some((up, _)) = path.rsplit_once('/')
            && !self.roots.iter().any(|r| r == up)
            && self.refused(up).is_none()
        {
            self.empty.insert(up.to_string());
        }
    }

    /// Moves `from` (a file or a folder) to `to` in the tree.
    fn moved(&mut self, from: &str, to: &str) {
        let under = format!("{from}/");
        let files: Vec<(String, (u64, i64))> = self
            .files
            .iter()
            .filter(|(p, _)| *p == from || p.starts_with(&under))
            .map(|(p, v)| (format!("{to}{}", &p[from.len()..]), *v))
            .collect();
        let empty: Vec<String> = self
            .empty
            .iter()
            .filter(|p| *p == from || p.starts_with(&under))
            .map(|p| format!("{to}{}", &p[from.len()..]))
            .collect();
        self.forget(from);
        self.files.extend(files);
        self.empty.extend(empty);
    }

    /// Why `path` may not be changed from this computer; None when it may. Only shared storage
    /// and SD cards, never an app's own folder there (Android/data, Android/obb), and never a
    /// name that would reach elsewhere.
    pub fn refused(&self, path: &str) -> Option<&'static str> {
        let Some(rest) = self
            .roots
            .iter()
            .find_map(|r| path.strip_prefix(&format!("{r}/")))
        else {
            return Some(OUTSIDE);
        };
        let parts: Vec<&str> = rest.split('/').collect();
        if parts
            .iter()
            .any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains(['\n', '\r', '\0']))
        {
            return Some(BAD_NAME);
        }
        let app_folder = parts.len() >= 2
            && parts[0].eq_ignore_ascii_case("Android")
            && ["data", "obb"]
                .iter()
                .any(|d| parts[1].eq_ignore_ascii_case(d));
        if app_folder || (parts.len() == 1 && parts[0].eq_ignore_ascii_case("Android")) {
            return Some(APP_FOLDER);
        }
        None
    }
}

/// Each of `times` (seconds since 1970) as a date and time on this computer's clock, for the
/// list.
pub fn dates(times: &[i64]) -> Vec<String> {
    let _zone = crate::export::time::hold_zone();
    times
        .iter()
        .map(|&t| match t {
            0 => String::new(),
            t => crate::export::time::when_ms(t.saturating_mul(1000)),
        })
        .collect()
}

const TOO_BIG_HERE: &str = "it is 4 GB or more, which a drive formatted as FAT32 cannot hold; copy \
     it to a drive formatted as exFAT or NTFS";
const OUTSIDE: &str = "Only the phone's own storage and its SD card can be changed from here.";
const BAD_NAME: &str = "That name cannot be used on the phone.";
const APP_FOLDER: &str = "Apps keep their own files in Android, and only they may change them.";

/// A name typed for a file or folder on the phone, or why it cannot be used.
pub fn check_name(name: &str) -> Result<&str, &'static str> {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\n', '\r', '\0']) {
        return Err(BAD_NAME);
    }
    Ok(name)
}

/// What a copy did: how many files came whole, and why each of the others did not.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Copied {
    pub copied: usize,
    pub failed: Vec<String>,
    /// Each phone file copied to this computer, and where its copy is.
    pub places: Vec<(PhoneFile, PathBuf)>,
}

impl Copied {
    /// In words for the user.
    pub fn words(&self, to: &str) -> String {
        let mut said = format!("Copied {} to {to}.", crate::words::files(self.copied));
        if let Some(first) = self.failed.first() {
            said += &format!(
                " {} did not copy: {first}",
                crate::words::files(self.failed.len())
            );
        }
        said
    }
}

/// `name` in `dir`, or with " (2)", " (3)"… before its extension when that is taken.
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// Copies `files` from the phone into the folder `to` on this computer, keeping the folders
/// below `base` (the phone folder they were chosen in). A file already there is never written
/// over: the copy gets " (2)" in its name. Each copy goes to a temporary name first and takes its
/// own only once whole, so Stop or a pulled cable leaves no half file.
pub fn copy_to_pc(
    phone: &dyn Device,
    files: &[PhoneFile],
    base: &str,
    to: &Path,
    report: &dyn Fn(Msg),
) -> Copied {
    let mut done = Copied::default();
    let base = format!("{}/", base.trim_end_matches('/'));
    // A USB stick formatted FAT32 cannot hold a file of 4 GB or more: such a file would fail
    // only after it was all sent.
    let fat32 = disk::is_fat32(to);
    for (n, file) in files.iter().enumerate() {
        if stopped() || phone.interrupted().is_some() {
            done.failed
                .extend(files[n..].iter().map(|f| format!("{} (stopped)", f.path)));
            break;
        }
        report(Msg::Progress {
            done: n,
            total: files.len(),
            now: file.path.clone(),
        });
        if fat32 && file.size > disk::FAT32_MOST {
            done.failed.push(format!("{} ({TOO_BIG_HERE})", file.path));
            continue;
        }
        let rel = file.path.strip_prefix(&base).unwrap_or(&file.path);
        let mut dir = to.to_path_buf();
        let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
        let Some((name, folders)) = parts.split_last() else {
            continue;
        };
        for folder in folders {
            dir.push(disk::safe_name(folder));
        }
        let landed = std::fs::create_dir_all(&dir)
            .map_err(|e| e.to_string())
            .and_then(|()| {
                let target = free_name(&dir, &disk::safe_name(name));
                let part = disk::reserve(&target).map_err(|e| e.to_string())?;
                phone.pull(&[file.path.as_str()], &part);
                let size = std::fs::metadata(&part).map(|m| m.len()).ok();
                if size != Some(file.size) {
                    let _ = disk::delete(&part);
                    return Err("the phone did not send all of it".into());
                }
                let target = free_name(&dir, &disk::safe_name(name));
                match disk::rename_patiently(&part, &target) {
                    Ok(_) => Ok(target),
                    Err(e) => {
                        let _ = disk::delete(&part);
                        Err(e.to_string())
                    }
                }
            });
        match landed {
            Ok(at) => {
                done.copied += 1;
                done.places.push((file.clone(), at));
            }
            Err(e) => done.failed.push(format!("{} ({e})", file.path)),
        }
    }
    done
}

/// Copies the files and folders `locals` from this computer into the phone folder `dir`, then
/// asks the phone to show the new pictures in its gallery. A name already in `dir` is never
/// written over: that file or folder is left out and named. Each file is checked on the phone
/// by its size afterwards, and the tree learns what arrived.
pub fn copy_to_phone(
    phone: &dyn Device,
    tree: &mut Tree,
    locals: &[PathBuf],
    dir: &str,
    report: &dyn Fn(Msg),
) -> Result<Copied, String> {
    let dir = dir.trim_end_matches('/').to_string();
    if let Some(why) = tree.refused(&format!("{dir}/x")) {
        return Err(why.into());
    }
    let mut done = Copied::default();
    // Every file to send: (on this computer, on the phone, size).
    let mut sending: Vec<(PathBuf, String, u64)> = Vec::new();
    let mut folders = BTreeSet::new();
    for local in locals {
        let Some(name) = local.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let remote = format!("{dir}/{name}");
        if tree.has(&remote) {
            done.failed
                .push(format!("{name} (the phone folder already has one)"));
            continue;
        }
        if local.is_file() {
            let size = std::fs::metadata(local).map_or(0, |m| m.len());
            sending.push((local.clone(), remote, size));
            continue;
        }
        let walked = disk::walk(local, |_| false);
        if let Some((at, e)) = walked.errors.first() {
            done.failed.push(format!("{} ({e})", at.display()));
            continue;
        }
        folders.insert(remote.clone());
        for found in walked.files {
            let at = format!("{remote}/{}", found.rel);
            if let Some((up, _)) = at.rsplit_once('/') {
                folders.insert(up.to_string());
            }
            sending.push((found.path, at, found.len));
        }
    }
    let steps: Vec<String> = folders
        .iter()
        .map(|f| format!("mkdir -p {}", sh_quote(f)))
        .collect();
    for (_, line) in step_lines(&steps, "__pb_end") {
        phone.shell(&line)?;
    }
    let mut sent = Vec::new();
    for (n, (local, remote, size)) in sending.iter().enumerate() {
        if stopped() || phone.interrupted().is_some() {
            done.failed.extend(
                sending[n..]
                    .iter()
                    .map(|f| format!("{} (stopped)", f.0.display())),
            );
            break;
        }
        report(Msg::Progress {
            done: n,
            total: sending.len(),
            now: remote.clone(),
        });
        match phone.push(std::slice::from_ref(local), remote) {
            Ok(()) => sent.push((remote.as_str(), *size)),
            Err(e) => done.failed.push(format!("{} ({e})", local.display())),
        }
    }
    // What arrived, by what the phone now holds: a push can end without saying it failed.
    let paths: Vec<&str> = sent.iter().map(|s| s.0).collect();
    let sizes = sizes_on_phone(phone, &paths);
    for (remote, size) in sent {
        if sizes.get(remote) == Some(&size) {
            done.copied += 1;
            tree.files.insert(remote.to_string(), (size, now()));
        } else {
            done.failed
                .push(format!("{remote} (it did not all arrive)"));
        }
    }
    tree.empty.extend(folders);
    let storages: BTreeSet<String> = tree
        .roots
        .iter()
        .filter(|r| dir.starts_with(r.as_str()))
        .cloned()
        .collect();
    rescan(phone, &storages);
    Ok(done)
}

/// Seconds since 1970 now.
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// The sizes the phone gives for `paths` that are there.
pub(super) fn sizes_on_phone(phone: &dyn Device, paths: &[&str]) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for chunk in paths.chunks(50) {
        let line = format!(
            "stat -c '%s %n' {}",
            chunk
                .iter()
                .map(|p| sh_quote(p))
                .collect::<Vec<_>>()
                .join(" ")
        );
        for l in phone.shell(&line).unwrap_or_default().lines() {
            if let Some((size, path)) = l.split_once(' ')
                && let Ok(size) = size.parse()
            {
                out.insert(path.to_string(), size);
            }
        }
    }
    out
}

/// The paths of `paths` still on the phone.
pub(super) fn still_there(
    phone: &dyn Device,
    paths: &[String],
) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    for chunk in paths.chunks(40) {
        let list = chunk
            .iter()
            .map(|p| sh_quote(p))
            .collect::<Vec<_>>()
            .join(" ");
        let said = phone.shell(&format!(
            r#"for f in {list}; do [ -e "$f" ] && echo "Y $f"; done; echo __pb_end"#
        ))?;
        if !said.contains("__pb_end") {
            return Err(NO_ANSWER.into());
        }
        out.extend(
            said.lines()
                .filter_map(|l| l.strip_prefix("Y "))
                .map(str::to_string),
        );
    }
    Ok(out)
}

const NO_ANSWER: &str =
    "The phone did not answer. Keep it plugged in and unlocked, then try again.";

/// Renames `path` on the phone to `name` in the same folder. Never over another file or folder.
pub fn rename(
    phone: &dyn Device,
    tree: &mut Tree,
    path: &str,
    name: &str,
) -> Result<String, String> {
    let name = check_name(name)?;
    let (dir, _) = path.rsplit_once('/').ok_or(BAD_NAME)?;
    let to = format!("{dir}/{name}");
    move_one(phone, tree, path, &to)?;
    Ok(to)
}

/// Moves each of `paths` into the phone folder `dir`, keeping its name. One whose name `dir`
/// already has is left where it is and named in the error.
pub fn move_into(
    phone: &dyn Device,
    tree: &mut Tree,
    paths: &[String],
    dir: &str,
) -> Result<usize, String> {
    let dir = dir.trim_end_matches('/');
    let mut moved = 0;
    let mut left = Vec::new();
    for path in paths {
        let name = path.rsplit('/').next().unwrap_or(path);
        let to = format!("{dir}/{name}");
        if to == *path || dir.starts_with(&format!("{path}/")) {
            left.push(format!("{name} (it cannot go into itself)"));
            continue;
        }
        match move_one(phone, tree, path, &to) {
            Ok(()) => moved += 1,
            Err(e) => left.push(format!("{name} ({e})")),
        }
    }
    match left.first() {
        None => Ok(moved),
        Some(first) => Err(format!(
            "Moved {}. {} stayed where they were: {first}",
            crate::words::count(moved),
            crate::words::count(left.len())
        )),
    }
}

/// Moves `from` to `to` on the phone, never over something there.
fn move_one(phone: &dyn Device, tree: &mut Tree, from: &str, to: &str) -> Result<(), String> {
    if let Some(why) = tree.refused(from).or_else(|| tree.refused(to)) {
        return Err(why.into());
    }
    if tree.has(to) {
        return Err("Something with that name is already there.".into());
    }
    phone.shell(&format!("mv -n {} {}", sh_quote(from), sh_quote(to)))?;
    let there = still_there(phone, &[from.to_string(), to.to_string()])?;
    if there.contains(from) || !there.contains(to) {
        return Err("The phone did not move it. Check that the phone is unlocked.".into());
    }
    tree.moved(from, to);
    Ok(())
}

/// Makes the folder `name` in the phone folder `dir`.
pub fn new_folder(
    phone: &dyn Device,
    tree: &mut Tree,
    dir: &str,
    name: &str,
) -> Result<String, String> {
    let name = check_name(name)?;
    let path = format!("{}/{name}", dir.trim_end_matches('/'));
    if let Some(why) = tree.refused(&path) {
        return Err(why.into());
    }
    if tree.has(&path) {
        return Err("Something with that name is already there.".into());
    }
    phone.shell(&format!("mkdir -p {}", sh_quote(&path)))?;
    tree.empty.insert(path.clone());
    Ok(path)
}

/// Deletes each of `paths` on the phone, a folder with all it holds, and says how many went.
/// The page lists them first and asks again; here each is checked once more, and what the
/// phone still has afterwards is named.
pub fn delete(phone: &dyn Device, tree: &mut Tree, paths: &[String]) -> Result<usize, String> {
    if let Some(why) = paths.iter().find_map(|p| tree.refused(p)) {
        return Err(why.into());
    }
    let steps: Vec<String> = paths
        .iter()
        .map(|p| format!("rm -rf {}", sh_quote(p)))
        .collect();
    for (_, line) in step_lines(&steps, "__pb_end") {
        phone.shell(&line)?;
    }
    let left = still_there(phone, paths)?;
    for path in paths.iter().filter(|p| !left.contains(*p)) {
        tree.forget(path);
    }
    let storages: BTreeSet<String> = tree
        .roots
        .iter()
        .filter(|r| paths.iter().any(|p| p.starts_with(r.as_str())))
        .cloned()
        .collect();
    rescan(phone, &storages);
    match left.iter().next() {
        None => Ok(paths.len()),
        Some(first) => Err(format!(
            "{} could not be deleted, such as {first}. Check that the phone is unlocked.",
            crate::words::count(left.len())
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, size: u64, mtime: i64) -> PhoneFile {
        PhoneFile {
            path: path.into(),
            size,
            mtime,
        }
    }

    fn tree() -> Tree {
        Tree::of(
            vec!["/sdcard".into(), "/storage/1A2B-3C4D".into()],
            vec![
                file("/sdcard/DCIM/Camera/IMG_1.jpg", 3_000_000, 1_765_000_000),
                file("/sdcard/DCIM/Camera/IMG_2.jpg", 2_000_000, 1_765_100_000),
                file("/sdcard/Download/menu.pdf", 120_000, 1_764_000_000),
                file("/sdcard/notes.txt", 400, 1_763_000_000),
                file("/sdcard/Android/data/com.app/cache.bin", 9, 1),
            ],
        )
    }

    #[test]
    fn a_file_with_no_time_has_no_date_beside_it() {
        let dates = dates(&[0, 1_765_000_000]);

        assert_eq!(dates[0], "");
        assert!(dates[1].starts_with("2025-12-0"), "{}", dates[1]);
    }

    #[test]
    fn a_folder_lists_its_folders_first_with_their_sizes_then_its_files() {
        let items = tree().items("/sdcard");

        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["Android", "DCIM", "Download", "notes.txt"]);
        let dcim = &items[1];
        assert!(dcim.folder);
        assert_eq!(
            (dcim.size, dcim.files, dcim.mtime),
            (5_000_000, 2, 1_765_100_000)
        );
        assert_eq!(items[3].path, "/sdcard/notes.txt");
    }

    #[test]
    fn a_chosen_folder_stands_for_every_file_below_it() {
        let files = tree().files_of(&["/sdcard/DCIM".into(), "/sdcard/notes.txt".into()]);

        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/sdcard/DCIM/Camera/IMG_1.jpg",
                "/sdcard/DCIM/Camera/IMG_2.jpg",
                "/sdcard/notes.txt"
            ]
        );
    }

    #[test]
    fn apps_own_folders_and_places_outside_storage_cannot_be_changed() {
        let t = tree();

        assert_eq!(t.refused("/sdcard/Download/menu.pdf"), None);
        assert_eq!(t.refused("/storage/1A2B-3C4D/Music"), None);
        assert_eq!(t.refused("/sdcard/Android/data/com.app"), Some(APP_FOLDER));
        assert_eq!(t.refused("/sdcard/android/OBB/game"), Some(APP_FOLDER));
        assert_eq!(t.refused("/sdcard/Android"), Some(APP_FOLDER));
        assert_eq!(t.refused("/data/data/com.app"), Some(OUTSIDE));
        assert_eq!(t.refused("/sdcard/../data"), Some(BAD_NAME));
        assert_eq!(t.refused("/sdcard"), Some(OUTSIDE));
    }

    #[test]
    fn a_typed_name_with_a_folder_sign_or_nothing_in_it_is_refused() {
        assert_eq!(check_name("  Trip photos "), Ok("Trip photos"));
        assert_eq!(check_name("a/b"), Err(BAD_NAME));
        assert_eq!(check_name(".."), Err(BAD_NAME));
        assert_eq!(check_name(" "), Err(BAD_NAME));
    }

    #[test]
    fn a_copy_never_takes_the_name_of_a_file_already_there() {
        let dir = tempfile::tempdir().unwrap();
        disk::write_whole(&dir.path().join("menu.pdf"), b"old").unwrap();
        disk::write_whole(&dir.path().join("menu (2).pdf"), b"older").unwrap();

        assert_eq!(
            free_name(dir.path(), "menu.pdf"),
            dir.path().join("menu (3).pdf")
        );
        assert_eq!(free_name(dir.path(), "new.pdf"), dir.path().join("new.pdf"));
        assert_eq!(
            free_name(dir.path(), ".nomedia"),
            dir.path().join(".nomedia")
        );
    }

    #[test]
    fn a_move_puts_a_folder_and_all_below_it_in_its_new_place() {
        let mut t = tree();

        t.moved("/sdcard/DCIM", "/sdcard/Old/DCIM");

        assert!(!t.has("/sdcard/DCIM"));
        assert_eq!(t.items("/sdcard/Old/DCIM/Camera").len(), 2);
    }
}
