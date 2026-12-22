//! What fills the phone: the room each storage has and what takes it, the biggest files and
//! folders, folders with nothing in them, and the caches apps leave in shared storage; and what
//! can be done about it. Only what was listed and shown is ever deleted.

#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

use super::files::{Copied, Tree, copy_to_pc};
use crate::backup::PhoneFile;
use crate::disk::Bytes;
use crate::job::Msg;
use crate::password::hex;
use crate::phone::{Device, sh_quote, step_lines};
use crate::restore::rescan;
use crate::tools::{NO_CHECKSUMS, OnPhone, delete_from_phone};
use crate::words;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// What a file holds, by the end of its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Photos,
    Videos,
    Music,
    Documents,
    Other,
}

const PHOTOS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "bmp", "heic", "heif", "avif", "dng", "tif", "tiff",
];
const VIDEOS: &[&str] = &[
    "mp4", "m4v", "mov", "3gp", "3g2", "mkv", "webm", "avi", "wmv",
];
const MUSIC: &[&str] = &[
    "mp3", "m4a", "aac", "wav", "ogg", "oga", "opus", "flac", "amr", "wma", "mid", "midi",
];
const DOCUMENTS: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "txt", "csv",
    "md", "epub", "htm", "html",
];

/// What the file named `name` holds.
pub fn kind_of(name: &str) -> Kind {
    let name = name.rsplit('/').next().unwrap_or(name);
    let Some((_, ext)) = name.rsplit_once('.') else {
        return Kind::Other;
    };
    let is = |list: &[&str]| list.iter().any(|e| ext.eq_ignore_ascii_case(e));
    if is(PHOTOS) {
        Kind::Photos
    } else if is(VIDEOS) {
        Kind::Videos
    } else if is(MUSIC) {
        Kind::Music
    } else if is(DOCUMENTS) {
        Kind::Documents
    } else {
        Kind::Other
    }
}

/// What the phone says about its room: each storage's size and free bytes, and the bytes its
/// apps take with their data. What it does not say is left out, never guessed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Room {
    storages: BTreeMap<String, (u64, u64)>,
    apps: Option<u64>,
}

/// One storage's room: used and free, when the phone said, and what takes it, each with its
/// words and bytes. The shares and `free` together are the whole storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filled {
    pub total: Option<(u64, u64)>,
    pub shares: Vec<(&'static str, u64)>,
}

impl Room {
    /// The room of `storages`, each (where it starts, size, free), with `apps` bytes of apps.
    pub fn of(storages: &[(&str, u64, u64)], apps: Option<u64>) -> Room {
        Room {
            storages: storages
                .iter()
                .map(|(root, size, free)| (root.to_string(), (*size, *free)))
                .collect(),
            apps,
        }
    }

    /// Asks the phone. Only reads.
    pub fn read(phone: &dyn Device, tree: &Tree) -> Room {
        let ask = |line: &str| phone.shell(line).unwrap_or_default();
        let storages = tree
            .roots
            .iter()
            .enumerate()
            .filter_map(|(i, root)| {
                // The phone's own storage is where its apps are too.
                let at = if i == 0 { "/data" } else { root };
                Some((
                    root.clone(),
                    from_df(&ask(&format!("df -k {}", sh_quote(at))))?,
                ))
            })
            .collect();
        Room {
            storages,
            apps: from_diskstats(&ask("dumpsys diskstats")),
        }
    }

    /// What takes the room of the storage `root`, biggest kinds of files first as they are
    /// named, then apps, then what is neither.
    pub fn filled(&self, tree: &Tree, root: &str) -> Filled {
        let own = tree.roots.first().is_some_and(|r| r == root);
        let mut kinds: BTreeMap<Kind, u64> = BTreeMap::new();
        let mut in_app_folders = 0_u64;
        let caches = tree
            .left_out
            .iter()
            .filter(|(p, _)| p.starts_with(&format!("{root}/")))
            .map(|(p, size)| (p.as_str(), *size));
        for (path, size) in tree.below(root).chain(caches) {
            let sum = match in_app_folder(root, path) {
                true => &mut in_app_folders,
                false => kinds.entry(kind_of(path)).or_default(),
            };
            *sum = sum.saturating_add(size);
        }
        // The phone's own count of its apps holds their folders in shared storage too.
        let apps = match self.apps {
            Some(apps) if own => apps.max(in_app_folders),
            _ => in_app_folders,
        };
        let of = |kind| kinds.get(&kind).copied().unwrap_or(0);
        let mut shares = vec![
            ("Photos", of(Kind::Photos)),
            ("Videos", of(Kind::Videos)),
            ("Music", of(Kind::Music)),
            ("Documents", of(Kind::Documents)),
            ("Other files", of(Kind::Other)),
            ("Apps and their data", apps),
        ];
        let total = self
            .storages
            .get(root)
            .map(|&(size, free)| (size.saturating_sub(free), free));
        if let Some((used, _)) = total {
            let known = shares.iter().map(|s| s.1).sum::<Bytes>().0;
            shares.push(("The system and the rest", used.saturating_sub(known)));
        }
        shares.retain(|s| s.1 > 0);
        Filled { total, shares }
    }
}

/// A storage's size and free bytes from what `df -k` printed: the numbers right before the use
/// percentage, of the last line, since a long disk name can take a line of its own.
fn from_df(df: &str) -> Option<(u64, u64)> {
    let fields: Vec<&str> = df
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())?
        .split_whitespace()
        .collect();
    let percent = fields.iter().position(|f| {
        f.strip_suffix('%')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })?;
    let kb = |back: usize| -> Option<u64> {
        fields
            .get(percent.checked_sub(back)?)?
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    let (size, free) = (kb(3)?, kb(1)?);
    (size > 0 && free <= size).then_some((size, free))
}

/// The bytes all apps take, with their data and caches, from what `dumpsys diskstats` printed:
/// the phone's own count, made about once a day. None on a phone that does not count them
/// (before Android 8).
fn from_diskstats(said: &str) -> Option<u64> {
    let value = |key: &str| {
        said.lines()
            .find_map(|l| l.trim().strip_prefix(key)?.trim().parse::<u64>().ok())
    };
    let app = value("App Size:")?;
    let more = [value("App Data Size:"), value("App Cache Size:")];
    Some(more.into_iter().flatten().fold(app, u64::saturating_add))
}

/// True for a file in Android/data or Android/obb of the storage `root`, the apps' own folders.
fn in_app_folder(root: &str, path: &str) -> bool {
    let mut parts = path
        .strip_prefix(root)
        .unwrap_or_default()
        .trim_start_matches('/')
        .split('/');
    parts
        .next()
        .is_some_and(|p| p.eq_ignore_ascii_case("Android"))
        && parts
            .next()
            .is_some_and(|p| p.eq_ignore_ascii_case("data") || p.eq_ignore_ascii_case("obb"))
}

/// The folder of a storage's own that Android and its apps make again when it is missing, so
/// deleting it when empty would only bring it back.
const MADE_AGAIN: [&str; 13] = [
    "Alarms",
    "Android",
    "Audiobooks",
    "DCIM",
    "Documents",
    "Download",
    "Movies",
    "Music",
    "Notifications",
    "Pictures",
    "Podcasts",
    "Recordings",
    "Ringtones",
];

/// A folder of caches, and what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cache {
    pub path: String,
    pub files: usize,
    pub size: u64,
}

impl Tree {
    /// The files below the storage or folder `dir`, with their sizes.
    fn below<'a>(&'a self, dir: &str) -> impl Iterator<Item = (&'a str, u64)> {
        let under = format!("{}/", dir.trim_end_matches('/'));
        self.files
            .range(under.clone()..)
            .map_while(move |(p, v)| p.starts_with(&under).then_some((p.as_str(), v.0)))
    }

    /// The `most` biggest files of the storage `root` that the user may change, biggest first.
    pub fn biggest_files(&self, root: &str, most: usize) -> Vec<PhoneFile> {
        let under = format!("{root}/");
        let mut all: Vec<PhoneFile> = self
            .files
            .iter()
            .filter(|(path, (size, _))| {
                *size > 0 && path.starts_with(&under) && self.refused(path).is_none()
            })
            .map(|(path, (size, mtime))| PhoneFile {
                path: path.clone(),
                size: *size,
                mtime: *mtime,
            })
            .collect();
        all.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
        all.truncate(most);
        all
    }

    /// The `most` folders of the storage `root` with the most bytes of files right in them,
    /// biggest first: (path, files, bytes). A folder in a folder counts for itself, so no byte is
    /// named twice.
    pub fn biggest_folders(&self, root: &str, most: usize) -> Vec<(String, usize, u64)> {
        let mut folders: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
        for (path, size) in self.below(root) {
            if let Some((dir, _)) = path.rsplit_once('/')
                && dir != root
            {
                let sum = folders.entry(dir).or_default();
                *sum = (sum.0.saturating_add(1), sum.1.saturating_add(size));
            }
        }
        let mut all: Vec<(String, usize, u64)> = folders
            .into_iter()
            .filter(|(_, (_, size))| *size > 0)
            .map(|(dir, (files, size))| (dir.to_string(), files, size))
            .collect();
        all.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        all.truncate(most);
        all
    }

    /// Folders with no file in them nor in any folder below, each named once by its top. The
    /// folders Android makes again and the apps' own ones are left out.
    pub fn empty_folders(&self) -> Vec<String> {
        let mut held: BTreeSet<&str> = BTreeSet::new();
        for path in self.files.keys().chain(self.left_out.keys()) {
            let mut at = path.as_str();
            while let Some((dir, _)) = at.rsplit_once('/') {
                if !held.insert(dir) {
                    break;
                }
                at = dir;
            }
        }
        let empty: BTreeSet<&str> = self
            .empty
            .iter()
            .map(String::as_str)
            .filter(|d| !held.contains(d) && self.refused(d).is_none() && !self.made_again(d))
            .collect();
        empty
            .iter()
            .filter(|d| d.rsplit_once('/').is_none_or(|(up, _)| !empty.contains(up)))
            .map(|d| d.to_string())
            .collect()
    }

    fn made_again(&self, dir: &str) -> bool {
        dir.rsplit_once('/').is_some_and(|(up, name)| {
            self.roots.iter().any(|r| r == up)
                && MADE_AGAIN.iter().any(|m| m.eq_ignore_ascii_case(name))
        })
    }

    /// The caches in shared storage, biggest first: what apps keep to be quicker and make again
    /// when it is gone. A file still being saved is not one.
    pub fn caches(&self) -> Vec<Cache> {
        let mut found: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
        for (path, size) in &self.left_out {
            if let Some(dir) = self.cache_of(path) {
                let sum = found.entry(dir).or_default();
                *sum = (sum.0.saturating_add(1), sum.1.saturating_add(*size));
            }
        }
        let mut out: Vec<Cache> = found
            .into_iter()
            .map(|(path, (files, size))| Cache {
                path: path.to_string(),
                files,
                size,
            })
            .collect();
        out.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
        out
    }

    /// The cache folder the file `path` is in: `cache` in an app's own folder in Android/data,
    /// or a folder named `.thumbnails` or `.cache` anywhere. None for any other file.
    fn cache_of<'a>(&self, path: &'a str) -> Option<&'a str> {
        if path.contains(['\n', '\r', '\0']) || path.split('/').any(|p| p == "..") {
            return None;
        }
        let root = self.roots.iter().find(|r| {
            path.strip_prefix(r.as_str())
                .is_some_and(|p| p.starts_with('/'))
        })?;
        let own = in_app_folder(root, path);
        // Each slash after the storage's own: the folder before it is named between the two.
        let slashes: Vec<usize> = path
            .match_indices('/')
            .map(|(at, _)| at)
            .filter(|at| *at >= root.len())
            .collect();
        let end =
            slashes
                .iter()
                .zip(slashes.iter().skip(1))
                .enumerate()
                .find(|(depth, (from, to))| {
                    let name = path.get(from.saturating_add(1)..**to).unwrap_or_default();
                    // Android, data and the app's own name come first.
                    name == ".thumbnails"
                        || name == ".cache"
                        || (own && *depth >= 3 && name == "cache")
                });
        path.get(..*end?.1.1)
    }
}

/// Reads every folder the phone's storages hold into `tree`, so that empty ones are known too.
/// A phone that does not list them leaves the tree as it was.
pub(super) fn add_folders(phone: &dyn Device, tree: &mut Tree) {
    for root in tree.roots.clone() {
        let said = phone
            .shell(&format!("find {}/ -type d 2>/dev/null", sh_quote(&root)))
            .unwrap_or_default();
        let under = format!("{root}/");
        let folders: Vec<String> = said
            .lines()
            .map(|l| l.trim_end_matches(['\r', '/']))
            .filter_map(|l| {
                // Toybox keeps both slashes of a root given with one at its end.
                let rest = l.strip_prefix(&under)?.trim_start_matches('/');
                (!rest.is_empty()).then(|| format!("{under}{rest}"))
            })
            .collect();
        tree.empty.extend(folders);
    }
}

/// Deletes the empty folders `folders` with the empty ones below them. The phone itself refuses
/// one that got a file since it was listed. Says how many are gone.
pub fn delete_empty(
    phone: &dyn Device,
    tree: &mut Tree,
    folders: &[String],
) -> Result<usize, String> {
    if let Some(why) = folders.iter().find_map(|p| tree.refused(p)) {
        return Err(why.into());
    }
    let mut all: Vec<String> = Vec::new();
    for folder in folders {
        let under = format!("{folder}/");
        all.extend(
            tree.empty
                .iter()
                .filter(|d| *d == folder || d.starts_with(&under))
                .cloned(),
        );
    }
    // The deepest first: a folder is empty once those in it are gone.
    all.sort_by(|a, b| b.cmp(a));
    all.dedup();
    let steps: Vec<String> = all
        .iter()
        .map(|p| format!("rmdir {}", sh_quote(p)))
        .collect();
    for (_, line) in step_lines(&steps, "__pb_end") {
        phone.shell(&line)?;
    }
    let left = super::files::still_there(phone, &all)?;
    tree.empty.retain(|d| !all.contains(d) || left.contains(d));
    let kept = folders.iter().filter(|f| left.contains(*f)).count();
    match folders.iter().find(|f| left.contains(*f)) {
        None => Ok(folders.len()),
        Some(first) => Err(format!(
            "{} could not be deleted, such as {first}. It may hold something now.",
            words::count(kept)
        )),
    }
}

/// Deletes the files of the cache folders `caches`, by the names they were listed with, and
/// leaves the folders for the apps to fill again. Says how many files went and the bytes freed.
pub fn clear_caches(
    phone: &dyn Device,
    tree: &mut Tree,
    caches: &[String],
) -> Result<(usize, u64), String> {
    let wanted: Vec<(String, u64)> = tree
        .left_out
        .iter()
        .filter(|(path, _)| {
            tree.cache_of(path)
                .is_some_and(|dir| caches.iter().any(|c| c == dir))
        })
        .map(|(path, size)| (path.clone(), *size))
        .collect();
    let steps: Vec<String> = wanted
        .iter()
        .map(|(p, _)| format!("rm -f {}", sh_quote(p)))
        .collect();
    for (_, line) in step_lines(&steps, "__pb_end") {
        phone.shell(&line)?;
    }
    let paths: Vec<String> = wanted.iter().map(|(p, _)| p.clone()).collect();
    let left = super::files::still_there(phone, &paths)?;
    let mut freed = (0_usize, 0_u64);
    for (path, size) in wanted.iter().filter(|(p, _)| !left.contains(p)) {
        tree.left_out.remove(path);
        freed = (freed.0.saturating_add(1), freed.1.saturating_add(*size));
    }
    if freed.0 == 0 && !left.is_empty() {
        return Err(
            "This phone lets only the apps themselves clear these caches. In the phone's Settings, open the app, then Storage, then Clear cache."
                .into(),
        );
    }
    let storages: BTreeSet<String> = tree.roots.iter().cloned().collect();
    rescan(phone, &storages);
    Ok(freed)
}

/// Copies `files` into the folder `to` on this computer, then deletes from the phone only those
/// whose copy holds the same bytes as the phone's file at that moment. Says what was copied and
/// what was deleted. A phone that cannot make checksums keeps every file.
pub fn move_to_pc(
    phone: &dyn Device,
    tree: &mut Tree,
    files: &[PhoneFile],
    to: &Path,
    report: &dyn Fn(Msg),
) -> Result<String, String> {
    if let Some(why) = files.iter().find_map(|f| tree.refused(&f.path)) {
        return Err(why.into());
    }
    if !phone.can_hash() {
        return Err(NO_CHECKSUMS.into());
    }
    let base = shared_folder(files);
    let done: Copied = copy_to_pc(phone, files, &base, to, report);
    report(Msg::Status("Checking the copies…".into()));
    let confirmed: Vec<OnPhone> = done
        .places
        .iter()
        .filter_map(|(file, at)| {
            let sum = hex(&crate::store::plain_sha256(at).ok()?);
            Some((file.path.clone(), file.size, sum, at.clone()))
        })
        .collect();
    let copied = done.words(&to.display().to_string());
    if confirmed.is_empty() {
        return Err(copied);
    }
    report(Msg::Status("Deleting from the phone…".into()));
    let deleted = delete_from_phone(phone, to, &confirmed)
        .map_err(|e| format!("{copied} {e}"))?
        .replace("in the backup", "on this computer");
    let paths: Vec<String> = confirmed.iter().map(|f| f.0.clone()).collect();
    let left = super::files::still_there(phone, &paths)?;
    for path in paths.iter().filter(|p| !left.contains(*p)) {
        tree.forget(path);
    }
    Ok(format!("{copied} {deleted}"))
}

/// The deepest folder that holds all of `files`.
fn shared_folder(files: &[PhoneFile]) -> String {
    let mut dirs = files
        .iter()
        .map(|f| f.path.rsplit_once('/').map_or("", |(dir, _)| dir));
    let mut shared: Vec<&str> = dirs.next().unwrap_or_default().split('/').collect();
    for dir in dirs {
        let same = shared
            .iter()
            .zip(dir.split('/'))
            .take_while(|(a, b)| **a == *b)
            .count();
        shared.truncate(same);
    }
    shared.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, size: u64) -> PhoneFile {
        PhoneFile {
            path: path.into(),
            size,
            mtime: 1_765_000_000,
        }
    }

    fn tree() -> Tree {
        let mut tree = Tree::of(
            vec!["/sdcard".into(), "/storage/1A2B-3C4D".into()],
            vec![
                file("/sdcard/DCIM/Camera/VID_1.mp4", 900),
                file("/sdcard/DCIM/Camera/IMG_1.JPG", 300),
                file("/sdcard/Download/menu.pdf", 50),
                file("/sdcard/Android/data/com.maps/files/city.map", 700),
                file("/storage/1A2B-3C4D/Music/song.mp3", 800),
            ],
        );
        tree.leave_out(vec![
            file("/sdcard/DCIM/.thumbnails/1.jpg", 20),
            file("/sdcard/Android/data/com.maps/cache/tiles/a.bin", 400),
            file("/sdcard/DCIM/Camera/.pending-1-IMG_2.jpg", 60),
        ]);
        tree
    }

    #[test]
    fn the_room_is_read_from_the_line_with_the_percentage() {
        let long = "Filesystem 1K-blocks Used Available Use% Mounted on\n/dev/block/dm-48\n 100 40 60 40% /data\n";
        let short = "Filesystem 1K-blocks Used Available Use% Mounted on\n/dev/fuse 200 50 150 25% /storage/1A2B-3C4D\n";
        // Android 6 prints rounded sizes and no percentage.
        let old = "Filesystem Size Used Free Blksize\n/data 5.6G 1.0G 4.6G 4096\n";

        assert_eq!(from_df(long), Some((102_400, 61_440)));
        assert_eq!(from_df(short), Some((204_800, 153_600)));
        assert_eq!(from_df(old), None);
        assert_eq!(from_df(""), None);
    }

    #[test]
    fn apps_are_counted_with_their_data_and_caches() {
        let said =
            "Latency: 0ms\nApp Size: 100\nApp Data Size: 20\nApp Cache Size: 3\nPhotos Size: 9\n";

        assert_eq!(from_diskstats(said), Some(123));
        assert_eq!(from_diskstats("Latency: 0ms\n"), None);
    }

    #[test]
    fn the_shares_and_the_free_room_come_to_the_whole_storage() {
        let room = Room::of(&[("/sdcard", 10_000, 4_000)], Some(2_000));

        let filled = room.filled(&tree(), "/sdcard");

        assert_eq!(filled.total, Some((6_000, 4_000)));
        assert_eq!(
            filled.shares,
            [
                ("Photos", 380),
                ("Videos", 900),
                ("Documents", 50),
                ("Apps and their data", 2_000),
                ("The system and the rest", 2_670)
            ]
        );
    }

    #[test]
    fn a_card_and_a_phone_that_says_nothing_show_only_what_was_listed() {
        let filled = Room::default().filled(&tree(), "/storage/1A2B-3C4D");

        assert_eq!(filled.total, None);
        assert_eq!(filled.shares, [("Music", 800)]);
    }

    #[test]
    fn the_biggest_files_leave_out_what_only_apps_may_change() {
        let sizes = |root| -> Vec<u64> {
            let files = tree().biggest_files(root, 2);
            files.iter().map(|f| f.size).collect()
        };

        assert_eq!(sizes("/sdcard"), [900, 300]);
        assert_eq!(sizes("/storage/1A2B-3C4D"), [800]);
    }

    #[test]
    fn a_folder_counts_only_the_files_right_in_it() {
        let folders = tree().biggest_folders("/sdcard", 2);

        assert_eq!(
            folders,
            [
                ("/sdcard/DCIM/Camera".to_string(), 2, 1_200),
                ("/sdcard/Android/data/com.maps/files".to_string(), 1, 700)
            ]
        );
    }

    #[test]
    fn an_empty_folder_is_named_by_its_top_and_androids_own_are_left_out() {
        let mut t = tree();
        t.empty = [
            "/sdcard/DCIM",
            "/sdcard/DCIM/Camera",
            "/sdcard/Movies",
            "/sdcard/Movies/Trips",
            "/sdcard/Old",
            "/sdcard/Old/A",
            "/sdcard/Old/A/B",
            "/sdcard/Android/data/com.maps/empty",
        ]
        .map(String::from)
        .into();

        assert_eq!(t.empty_folders(), ["/sdcard/Movies/Trips", "/sdcard/Old"]);
    }

    #[test]
    fn caches_are_each_apps_own_folder_and_the_gallerys_previews() {
        let paths: Vec<(String, u64)> = tree()
            .caches()
            .into_iter()
            .map(|c| (c.path, c.size))
            .collect();

        assert_eq!(
            paths,
            [
                ("/sdcard/Android/data/com.maps/cache".to_string(), 400),
                ("/sdcard/DCIM/.thumbnails".to_string(), 20)
            ]
        );
    }

    #[test]
    fn a_file_named_like_a_cache_is_not_one() {
        let t = tree();

        assert_eq!(t.cache_of("/sdcard/Android/data/com.maps/cache"), None);
        assert_eq!(t.cache_of("/sdcard/Documents/cache/a.txt"), None);
        assert_eq!(t.cache_of("/sdcard/Android/data/cache/files/a"), None);
        assert_eq!(t.cache_of("/data/Android/data/a/cache/b"), None);
    }

    #[test]
    fn files_of_two_folders_are_copied_below_the_folder_they_share() {
        let files = [
            file("/sdcard/DCIM/A/1.jpg", 1),
            file("/sdcard/DCIM/B/2.jpg", 1),
        ];

        assert_eq!(shared_folder(&files), "/sdcard/DCIM");
        assert_eq!(shared_folder(&files[..1]), "/sdcard/DCIM/A");
    }

    /// Against a phone or emulator, in a folder of its own that it removes again.
    mod on_phone {
        use super::*;
        use crate::phone::AdbDevice;

        const DIR: &str = "/sdcard/E2E-space";

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn what_fills_the_phone_is_read_and_cleaned_up() {
            let phone = AdbDevice::new(std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL"));
            let make = format!(
                "rm -rf {DIR}; mkdir -p {DIR}/empty/inner {DIR}/kept {DIR}/.cache; dd if=/dev/zero of={DIR}/kept/big.mp4 bs=1000000 count=9 2>/dev/null; echo x > {DIR}/.cache/x.bin"
            );
            phone.shell(&make).unwrap();
            let mut tree = Tree::read(&phone).unwrap();
            let sdk = phone.shell("getprop ro.build.version.sdk").unwrap();
            let sdk: u32 = sdk.trim().parse().unwrap();

            let filled = Room::read(&phone, &tree).filled(&tree, "/sdcard");
            assert!(
                filled
                    .shares
                    .iter()
                    .any(|(kind, n)| *kind == "Videos" && *n >= 9_000_000)
            );
            // Older phones print no use percentage.
            if sdk >= 28 {
                let (used, free) = filled.total.expect("the phone's room");
                assert!(used > 0 && free > 0);
            }
            // A phone counts its apps once a day, so a fresh emulator may not have yet.
            let counted = phone.shell("dumpsys diskstats").unwrap();
            if counted.contains("App Size:") {
                let apps = filled.shares.iter().map(|(kind, _)| *kind);
                assert!(apps.into_iter().any(|kind| kind == "Apps and their data"));
            }

            let empty = format!("{DIR}/empty");
            assert!(
                tree.empty_folders().contains(&empty),
                "{:?}",
                tree.empty_folders()
            );
            delete_empty(&phone, &mut tree, &[empty]).unwrap();
            let cache = format!("{DIR}/.cache");
            assert!(tree.caches().iter().any(|c| c.path == cache));
            assert_eq!(clear_caches(&phone, &mut tree, &[cache]).unwrap().0, 1);

            let big = tree.files_of(&[format!("{DIR}/kept")]);
            let to = tempfile::tempdir().unwrap();
            let moved = move_to_pc(&phone, &mut tree, &big, to.path(), &|_| {});
            if phone.can_hash() {
                moved.unwrap();
                assert_eq!(
                    std::fs::metadata(to.path().join("big.mp4")).unwrap().len(),
                    9_000_000
                );
            } else {
                moved.unwrap_err();
            }
            let left = phone.shell(&format!("find {DIR} -type f")).unwrap();
            assert_eq!(left.trim().is_empty(), phone.can_hash(), "{left}");
            phone.shell(&format!("rm -rf {DIR}")).unwrap();
        }
    }
}
