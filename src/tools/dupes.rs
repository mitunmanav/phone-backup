//! Finding identical files in a backup and deleting the extra copies.

use super::Dupes;
use crate::store::StoredFile;
use crate::words::{files, size};
use crate::{backup, disk, job, restore, store, words};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Identical files in the backup's photos and files: same size first, then the same SHA-256.
/// Each group starts with the copy to keep: the camera's own, where there is one.
/// Also what could not be read, so was not looked at. Stops when the Tools page's Stop button is
/// pressed.
pub fn duplicates(folder: &Path, say: &dyn Fn(String)) -> Result<Dupes, String> {
    duplicates_until(folder, say, &job::stopped)
}

/// [`duplicates`], ending early when `stop` answers true.
fn duplicates_until(
    folder: &Path,
    say: &dyn Fn(String),
    stop: &(dyn Fn() -> bool + Sync),
) -> Result<Dupes, String> {
    let listing = restore::backup_listing(folder, None)?;
    let mut unread: Vec<String> = listing.note().into_iter().collect();
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    for (path, n, _) in listing.files {
        if n > 0 {
            by_size.entry(n).or_default().push(path);
        }
    }
    // Two names of one file (hard links) are one file, not two copies: only the first name is
    // compared, so deleting one never deletes what the other name shows.
    for paths in by_size.values_mut().filter(|p| p.len() > 1) {
        paths.sort();
        let mut seen = HashSet::new();
        paths.retain(|p| disk::file_id(p).map_or(true, |id| seen.insert(id)));
    }
    // Only files that share their size with another can have a twin, so only those are read.
    let same: Vec<(PathBuf, u64)> = by_size
        .into_iter()
        .filter(|(_, p)| p.len() > 1)
        .flat_map(|(n, paths)| paths.into_iter().map(move |p| (p, n)))
        .collect();
    // Big plain files are first compared by their two ends, which is quick; only those that
    // still have a twin are read whole.
    let mut said = usize::MAX;
    let ends = job::par_map(
        &same,
        |(path, n)| (!stop()).then(|| ends_sum(path, *n)).flatten(),
        &mut |done| {
            if done / 50 != said / 50 {
                said = done;
                say(format!(
                    "Looking at {} of {}…",
                    words::count(done),
                    files(same.len())
                ));
            }
        },
    );
    if stop() {
        return Err("You stopped the search. Nothing was changed.".into());
    }
    let same = with_twin_ends(same, ends);
    let mut said = usize::MAX;
    let sums = job::par_map(
        &same,
        |(path, _)| (!stop()).then(|| store::plain_sha256(path).ok()).flatten(),
        &mut |done| {
            if done / 50 != said / 50 {
                said = done;
                say(format!(
                    "Comparing {} of {}…",
                    words::count(done),
                    files(same.len())
                ));
            }
        },
    );
    if stop() {
        return Err("You stopped the search. Nothing was changed.".into());
    }
    // A file that could not be read is not compared, and the search says so.
    let failed = sums.iter().filter(|s| s.is_none()).count();
    if failed > 0 {
        unread.push(format!(
            "{} could not be read, so {} not compared.",
            files(failed),
            if failed == 1 { "it was" } else { "they were" }
        ));
    }
    let mut by_hash: HashMap<(u64, [u8; 32]), Vec<PathBuf>> = HashMap::new();
    for ((path, n), sum) in same.into_iter().zip(sums) {
        if let Some(sum) = sum {
            by_hash.entry((n, sum)).or_default().push(path);
        }
    }
    let mut groups: Vec<Vec<(PathBuf, u64)>> = by_hash
        .into_iter()
        .filter(|(_, g)| g.len() > 1)
        .map(|((n, _), mut g)| {
            g.sort_by_cached_key(|path| (keep_place(folder, path), path.clone()));
            g.into_iter().map(|p| (p, n)).collect()
        })
        .collect();
    let waste = |g: &Vec<(PathBuf, u64)>| g[0].1 * (g.len() as u64 - 1);
    groups.sort_by(|a, b| waste(b).cmp(&waste(a)).then_with(|| a[0].0.cmp(&b[0].0)));
    Ok((groups, (!unread.is_empty()).then(|| unread.join(" "))))
}

/// Where a copy stands among its twins, the one to keep first: a photo in the camera's folder,
/// then any other folder, then an app's own folder, where chat apps save what was sent in them.
fn keep_place(root: &Path, path: &Path) -> u8 {
    let inside = path.strip_prefix(root).unwrap_or(path);
    // The first folder is the phone's storage or its memory card.
    let top = inside.components().nth(1).map(|c| c.as_os_str());
    match top.and_then(|name| name.to_str()) {
        Some("DCIM") => 0,
        Some("Android") => 2,
        _ => 1,
    }
}

/// Bytes read at each end of a big file before it is read whole.
const END_BYTES: u64 = 64 * 1024;

/// SHA-256 of the first and last [`END_BYTES`] of the plain file at `path`, `n` bytes long.
/// None for a sealed file, whose ends are not its own bytes, for a file small enough to read
/// whole at once, and for one that cannot be read: those are all read whole.
fn ends_sum(path: &Path, n: u64) -> Option<[u8; 32]> {
    use sha2::Digest;
    use std::io::{Read, Seek, SeekFrom};
    if n <= END_BYTES.saturating_mul(2) {
        return None;
    }
    let StoredFile::Plain(at) = store::locate(path)? else {
        return None;
    };
    let mut file = fs::File::open(at).ok()?;
    let mut buf = vec![0; usize::try_from(END_BYTES).ok()?];
    let mut h = sha2::Sha256::new();
    file.read_exact(&mut buf).ok()?;
    h.update(&buf);
    file.seek(SeekFrom::Start(n.checked_sub(END_BYTES)?)).ok()?;
    file.read_exact(&mut buf).ok()?;
    h.update(&buf);
    Some(h.finalize().into())
}

/// The files of `same` (path and size) that may still have a twin once `ends` (from
/// [`ends_sum`], in the same order) are known: a file whose ends match no other file of its
/// size is left out. A size with a file whose ends are unknown keeps all its files, since that
/// file is compared whole.
fn with_twin_ends(same: Vec<(PathBuf, u64)>, ends: Vec<Option<[u8; 32]>>) -> Vec<(PathBuf, u64)> {
    let mut unknown: HashSet<u64> = HashSet::new();
    let mut count: HashMap<(u64, [u8; 32]), usize> = HashMap::new();
    for ((_, n), end) in same.iter().zip(&ends) {
        match end {
            Some(end) => *count.entry((*n, *end)).or_default() += 1,
            None => {
                unknown.insert(*n);
            }
        }
    }
    same.into_iter()
        .zip(ends)
        .filter(|((_, n), end)| {
            unknown.contains(n)
                || end
                    .as_ref()
                    .is_some_and(|end| count.get(&(*n, *end)).is_some_and(|&c| c > 1))
        })
        .map(|(file, _)| file)
        .collect()
}

/// Deletes the ticked copies from the backup on this computer, and their checksums, so
/// Verify does not call them missing. Each comes with a copy that stays; a file whose contents
/// no longer match that copy (a backup ran since the search) is kept, and so is one outside
/// `folder`. While a copy is checked and deleted, the copy that stays is held open so that
/// nothing can change or delete it (on Windows), and the copy itself is first moved to a
/// private name, so the file compared is the very file deleted.
/// A backup with a password that is locked is refused, whatever the password protects: the
/// checksum list saved after cannot be signed, and would then count as changed.
pub fn delete_copies(
    folder: &Path,
    paths: &[(PathBuf, u64, PathBuf)],
) -> Result<String, job::JobError> {
    let _only_run = crate::disk::lock_backup(folder)?;
    if crate::password::locked(folder) {
        return Err(job::JobError::Locked);
    }
    Ok(delete_copies_with(folder, paths, &|_, _| {}, &|_| {})?)
}

/// What deleting one copy did.
enum Deleted {
    Gone,
    /// Not the same as the copy that stays: put back.
    Differs,
    /// Not the same, and a new file took its name meanwhile: it is kept at this name beside it.
    SetAside(PathBuf),
    /// Could not be deleted, and a new file took its name meanwhile: kept at this name beside it.
    LeftAside(PathBuf),
    /// Outside the backup, or the same file as the copy that stays.
    Outside,
    /// Another name (hard link) of the copy that stays.
    SameFile,
    Failed,
}

/// `delete_copies`, calling `between(copy, keep)` once a copy is moved aside, before it is
/// compared, and `just_before(keep)` once it matched, right before it is deleted.
fn delete_copies_with(
    folder: &Path,
    paths: &[(PathBuf, u64, PathBuf)],
    between: &dyn Fn(&Path, &Path),
    just_before: &dyn Fn(&Path),
) -> Result<String, String> {
    let inside = fs::canonicalize(folder).ok();
    let (mut gone, mut bytes, mut failed, mut differ, mut outside) = (0, 0, 0, 0, 0);
    let mut same = 0;
    let mut aside = Vec::new();
    let mut left = Vec::new();
    for (path, n, keep) in paths {
        match delete_one(inside.as_deref(), path, keep, between, just_before) {
            Deleted::Gone => {
                gone += 1;
                bytes = u64::saturating_add(bytes, *n);
            }
            Deleted::Differs => differ += 1,
            Deleted::SetAside(at) => aside.push(at),
            Deleted::LeftAside(at) => left.push(at),
            Deleted::Outside => outside += 1,
            Deleted::SameFile => same += 1,
            Deleted::Failed => failed += 1,
        }
    }
    // Drops the sums of files no longer in the folder; hashes only the copies kept aside.
    let mut kept_aside = aside.clone();
    kept_aside.extend(left.iter().cloned());
    let sums = backup::update_sums(folder, &[], &kept_aside, &|_| {});
    let mut msg = format!(
        "Deleted {} from the backup, freeing {}.",
        copies(gone),
        size(bytes)
    );
    if failed > 0 {
        msg += &format!(
            " {} could not be deleted; close any app that has them open.",
            copies(failed)
        );
    }
    if differ > 0 {
        msg += &format!(
            " {} kept: {} no longer the same as the copy that stays. Search again to see.",
            copies(differ),
            if differ == 1 { "it is" } else { "they are" }
        );
    }
    if let Some(first) = aside.first() {
        msg += &format!(
            " {} changed while being deleted and a new file took {} name, so {} kept under another name, for example {}.",
            copies(aside.len()),
            if aside.len() == 1 { "its" } else { "their" },
            if aside.len() == 1 {
                "it is"
            } else {
                "they are"
            },
            first.display()
        );
    }
    if let Some(first) = left.first() {
        msg += &format!(
            " {} could not be deleted, and a new file took {} name, so {} kept under another name, for example {}.",
            copies(left.len()),
            if left.len() == 1 { "its" } else { "their" },
            if left.len() == 1 { "it is" } else { "they are" },
            first.display()
        );
    }
    if outside > 0 {
        msg += &format!(
            " {} left alone: {} not inside this backup.",
            copies(outside),
            if outside == 1 { "it is" } else { "they are" }
        );
    }
    if same > 0 {
        msg += &format!(
            " {} left alone: {} another name of the copy that stays, so deleting {} would free nothing.",
            copies(same),
            if same == 1 { "it is" } else { "each is" },
            if same == 1 { "it" } else { "them" }
        );
    }
    if let Err(e) = sums {
        msg += &format!(
            " The checksum file could not be updated ({e}), so Verify may call the deleted copies missing."
        );
    }
    Ok(msg)
}

/// Deletes `path` when it still holds what `keep` holds. Both must be inside `folder` (as
/// `fs::canonicalize` gives it) and be two different files.
fn delete_one(
    folder: Option<&Path>,
    path: &Path,
    keep: &Path,
    between: &dyn Fn(&Path, &Path),
    just_before: &dyn Fn(&Path),
) -> Deleted {
    let (Some(folder), Ok(real), Ok(twin)) =
        (folder, fs::canonicalize(path), fs::canonicalize(keep))
    else {
        return Deleted::Outside;
    };
    if !real.starts_with(folder) || !twin.starts_with(folder) || real == twin {
        return Deleted::Outside;
    }
    // A file is held and compared by what it is, so a hard link of `keep` would match itself.
    match (disk::file_id(path), disk::file_id(keep)) {
        (Ok(a), Ok(b)) if a == b => return Deleted::SameFile,
        (Ok(_), Ok(_)) => {}
        _ => return Deleted::Failed,
    }
    let Ok(_held) = disk::hold(keep) else {
        return Deleted::Failed;
    };
    // Linux cannot keep another program from changing the held copy: what it was is noted, to
    // look at again right before the other copy is deleted.
    #[cfg(target_os = "linux")]
    let Some(seen) = super::Seen::of(&_held) else {
        return Deleted::Failed;
    };
    let Ok(at) = disk::reserve(path) else {
        return Deleted::Failed;
    };
    // Aside to a reserved name on the same drive, before it is checked and deleted.
    if disk::rename_patiently(path, &at).is_err() {
        let _ = fs::remove_file(&at);
        return Deleted::Failed;
    }
    between(path, keep);
    // The copy set aside is the same file as `path`, under a reserved name.
    let aside = StoredFile::at(path).moved_to(at.clone());
    if store::same_contents(&aside, &StoredFile::at(keep)) {
        just_before(keep);
        // The copy that stays is still the very file compared, of the same size and time.
        #[cfg(target_os = "linux")]
        if !seen.still_at(keep) {
            return match put_back(&at, path) {
                Ok(()) => Deleted::Differs,
                Err(_) => Deleted::SetAside(keep_visible(&at, path).unwrap_or(at)),
            };
        }
        if fs::remove_file(&at).is_ok() {
            return Deleted::Gone;
        }
        return match put_back(&at, path) {
            Ok(()) => Deleted::Failed,
            // A staging name would be swept away by a later backup, so it gets a plain one.
            Err(_) => Deleted::LeftAside(keep_visible(&at, path).unwrap_or(at)),
        };
    }
    match put_back(&at, path) {
        Ok(()) => Deleted::Differs,
        // A staging name would be swept away by a later backup, so it gets a plain one.
        Err(_) => Deleted::SetAside(keep_visible(&at, path).unwrap_or(at)),
    }
}

/// Moves the copy at `at` to a plain name beside `path` that no file has: "a (kept by duplicate
/// finder).jpg", then "... finder 2).jpg" and so on. A sealed copy keeps its `.pbenc` ending.
fn keep_visible(at: &Path, path: &Path) -> std::io::Result<PathBuf> {
    let plain = store::plain_path(path);
    let name = plain.file_name().unwrap_or_default().to_string_lossy();
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name.as_ref(), String::new()),
    };
    for n in 1..1000 {
        let tag = match n {
            1 => "kept by duplicate finder".to_string(),
            n => format!("kept by duplicate finder {n}"),
        };
        let named = |stem: &str, ext: &str| {
            StoredFile::at(path).named(&plain.with_file_name(format!("{stem} ({tag}){ext}")))
        };
        let mut to = named(stem, &ext);
        // Cut at the end of the name, before the tag, so it fits the drive.
        let over = to
            .file_name()
            .map_or(0, |n| n.len())
            .saturating_sub(KEPT_NAME_MOST);
        if over > 0 {
            to = match stem.len() > over {
                true => named(cut_end(stem, over), &ext),
                // An extension too long to keep is cut as part of the name.
                false => named(cut_end(&name, over), ""),
            };
        }
        // A sealed copy is bound to its place, so under a new name it is sealed again.
        let aside = StoredFile::at(path).moved_to(at.to_path_buf());
        match aside.move_to(&to, put_back) {
            Ok(()) => return Ok(to),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// The most bytes a kept copy's name may have. Drives Linux keeps its files on take names of
/// at most 255 bytes, and a letter of Hindi or Chinese is three: a long name with the tag added
/// would not fit, and the copy would be left under its staging name, which a later backup
/// sweeps away. Windows names are left as they are.
const KEPT_NAME_MOST: usize = if cfg!(target_os = "linux") {
    255
} else {
    usize::MAX
};

/// `name` without at least its last `bytes` bytes, cut between two letters.
fn cut_end(name: &str, bytes: usize) -> &str {
    let mut end = name.len().saturating_sub(bytes);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

/// Moves the copy at `at` back to `path`, never over a file that took `path` meanwhile, even
/// on a drive without hard links.
fn put_back(at: &Path, path: &Path) -> std::io::Result<()> {
    disk::move_if_free(at, path)
}

fn copies(n: usize) -> String {
    format!(
        "{} {}",
        words::count(n),
        if n == 1 { "copy" } else { "copies" }
    )
}

#[cfg(test)]
mod tests {
    use super::super::put;
    use super::*;
    use crate::password;

    #[test]
    fn groups_only_files_with_the_same_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "files/a.jpg", "same");
        put(root, "files/b/a copy.jpg", "same");
        put(root, "files/other.jpg", "diff"); // same size, other bytes
        put(root, "files/short.jpg", "x");
        put(root, "files/empty1", "");
        put(root, "files/empty2", "");

        let (groups, _) = duplicates_until(root, &|_| {}, &|| false).unwrap();

        let names: Vec<Vec<PathBuf>> = groups
            .iter()
            .map(|g| {
                g.iter()
                    .map(|(p, _)| p.strip_prefix(root).unwrap().to_path_buf())
                    .collect()
            })
            .collect();
        assert_eq!(
            names,
            [[
                Path::new("files").join("a.jpg"),
                Path::new("files").join("b").join("a copy.jpg")
            ]]
        );
        assert_eq!(groups[0][0].1, 4);
    }

    #[test]
    fn the_cameras_own_copy_is_the_one_to_keep() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let chat = put(
            root,
            "files/Android/media/com.whatsapp/WhatsApp/Media/IMG-1.jpg",
            "same",
        );
        let camera = put(root, "files/DCIM/Camera/IMG_1.jpg", "same");
        let album = put(root, "files/Album/one.jpg", "same");

        let (groups, _) = duplicates_until(root, &|_| {}, &|| false).unwrap();

        let order: Vec<_> = groups[0].iter().map(|(path, _)| path.clone()).collect();
        assert_eq!(order, [camera, album, chat]);
    }

    #[test]
    fn two_names_of_one_file_are_not_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let a = put(dir.path(), "files/a.jpg", "same");
        disk::link(&a, &dir.path().join("files/b.jpg")).unwrap();

        let (groups, _) = duplicates_until(dir.path(), &|_| {}, &|| false).unwrap();

        assert!(groups.is_empty());
    }

    #[test]
    fn copies_are_not_deleted_from_a_locked_backup() {
        use crate::password::{Scope, forget, set_password};
        // Its files are plain, so finding copies asks for no password, but deleting them
        // saves the checksum list, which only an unlocked backup can sign.
        let dir = tempfile::tempdir().unwrap();
        let a = put(dir.path(), "files/a.jpg", "same");
        let b = put(dir.path(), "files/b.jpg", "same");
        set_password(dir.path(), "pw", Scope::Data).unwrap();
        forget(dir.path());

        let e = delete_copies(dir.path(), &[(b.clone(), 4, a.clone())]).unwrap_err();

        assert_eq!(e, job::JobError::Locked);
        assert!(a.exists() && b.exists());
    }

    #[test]
    fn a_copy_that_is_another_name_of_the_kept_file_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let a = put(dir.path(), "files/a.jpg", "same");
        let b = dir.path().join("files/b.jpg");
        disk::link(&a, &b).unwrap();

        let msg = delete_copies(dir.path(), &[(b.clone(), 4, a.clone())]).unwrap();

        assert!(
            msg.contains("1 copy left alone: it is another name"),
            "{msg}"
        );
        assert!(a.exists() && b.exists());
    }

    #[test]
    fn big_files_of_one_size_that_differ_at_either_end_are_not_read_whole() {
        let dir = tempfile::tempdir().unwrap();
        let big = |first: u8, last: u8| {
            let mut bytes = vec![7u8; 300_000];
            bytes[0] = first;
            bytes[299_999] = last;
            bytes
        };
        for (name, bytes) in [
            ("a.jpg", big(1, 1)),
            ("b.jpg", big(2, 1)),
            ("c.jpg", big(1, 2)),
            ("d.jpg", big(1, 1)),
        ] {
            let path = dir.path().join("files").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let said = std::sync::Mutex::new(Vec::new());

        let (groups, _) =
            duplicates_until(dir.path(), &|s| said.lock().unwrap().push(s), &|| false).unwrap();

        assert_eq!(groups.len(), 1);
        let names: Vec<_> = groups[0]
            .iter()
            .map(|(p, _)| p.file_name().unwrap())
            .collect();
        assert_eq!(names, ["a.jpg", "d.jpg"]);
        // Only the two that match at both ends are read whole.
        let said = said.into_inner().unwrap();
        let whole: Vec<_> = said.iter().filter(|s| s.starts_with("Comparing")).collect();
        assert!(!whole.is_empty(), "{said:?}");
        assert!(whole.iter().all(|s| s.ends_with("of 2 files…")), "{said:?}");
    }

    #[test]
    fn a_plain_file_and_a_sealed_file_of_one_size_are_still_compared_whole() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        password::set_password(root, "pw", password::Scope::All).unwrap();
        let bytes = vec![5u8; 300_000];
        fs::write(root.join("files/a.jpg"), &bytes).unwrap();
        let b = store::write_file(root, &root.join("files/b.jpg"), &bytes).unwrap();
        assert!(store::is_sealed(&b));

        let (groups, _) = duplicates_until(root, &|_| {}, &|| false).unwrap();
        password::forget(root);

        assert_eq!(groups.len(), 1, "{groups:?}");
    }

    #[test]
    fn stop_ends_the_search_without_changes() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "files/a.jpg", "same");
        put(dir.path(), "files/b.jpg", "same");

        let said = duplicates_until(dir.path(), &|_| {}, &|| true);

        assert_eq!(
            said,
            Err("You stopped the search. Nothing was changed.".into())
        );
    }

    #[test]
    fn deletes_a_copy_that_still_matches() {
        let dir = tempfile::tempdir().unwrap();
        let a = put(dir.path(), "files/a.jpg", "same");
        let b = put(dir.path(), "files/b.jpg", "same");

        let msg = delete_copies(dir.path(), &[(b.clone(), 4, a.clone())]).unwrap();

        assert!(msg.starts_with("Deleted 1 copy from the backup"), "{msg}");
        assert!(!b.exists() && a.exists());
    }

    #[test]
    fn keeps_a_copy_that_changed_since_the_search() {
        let dir = tempfile::tempdir().unwrap();
        let a = put(dir.path(), "files/a.jpg", "same");
        let b = put(dir.path(), "files/b.jpg", "new!");

        let msg = delete_copies(dir.path(), &[(b.clone(), 4, a)]).unwrap();

        assert!(msg.contains("1 copy kept"), "{msg}");
        assert!(b.exists());
    }

    #[test]
    fn finds_and_deletes_copies_in_a_protected_backup() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        password::set_password(root, "pw", password::Scope::All).unwrap();
        let a = store::write_file(root, &root.join("files/a.jpg"), b"same").unwrap();
        let b = store::write_file(root, &root.join("files/b.jpg"), b"same").unwrap();
        assert!(store::is_sealed(&a) && store::is_sealed(&b));

        let (groups, _) = duplicates_until(root, &|_| {}, &|| false).unwrap();
        let msg = delete_copies(root, &[(b.clone(), 4, a.clone())]).unwrap();
        password::forget(root);

        assert_eq!(groups.len(), 1);
        assert!(msg.starts_with("Deleted 1 copy from the backup"), "{msg}");
        assert!(!b.exists() && a.exists());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_counted_in_the_duplicate_search() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        password::set_password(root, "pw", password::Scope::All).unwrap();
        store::write_file(root, &root.join("files/a.jpg"), b"same").unwrap();
        let b = store::write_file(root, &root.join("files/b.jpg"), b"same").unwrap();
        // Damaged: the same size, but it no longer opens.
        let mut bytes = fs::read(&b).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(&b, bytes).unwrap();

        let (groups, unread) = duplicates_until(root, &|_| {}, &|| false).unwrap();
        password::forget(root);

        assert!(groups.is_empty());
        assert_eq!(
            unread.as_deref(),
            Some("1 file could not be read, so it was not compared.")
        );
    }

    #[test]
    fn a_file_written_at_the_same_name_during_delete_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let a = put(dir.path(), "files/a.jpg", "same");
        let b = put(dir.path(), "files/b.jpg", "same");
        let new_photo = |copy: &Path, _: &Path| fs::write(copy, "a new photo").unwrap();

        let msg = delete_copies_with(
            dir.path(),
            &[(b.clone(), 4, a.clone())],
            &new_photo,
            &|_| {},
        )
        .unwrap();

        assert!(msg.starts_with("Deleted 1 copy from the backup"), "{msg}");
        assert_eq!(fs::read_to_string(&b).unwrap(), "a new photo");
        assert_eq!(fs::read_to_string(&a).unwrap(), "same");
        assert_eq!(fs::read_dir(dir.path().join("files")).unwrap().count(), 2);
    }

    /// Windows keeps the copy that stays from changing while the other is deleted; Linux looks
    /// at it again first.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_stays_when_the_copy_that_stays_changes_right_before_the_delete() {
        let replaced = |keep: &Path| {
            let new = keep.with_extension("new");
            fs::write(&new, "else").unwrap();
            fs::rename(new, keep).unwrap();
        };
        let edited = |keep: &Path| fs::write(keep, "edited").unwrap();
        let removed = |keep: &Path| fs::remove_file(keep).unwrap();
        for change in [&replaced as &dyn Fn(&Path), &edited, &removed] {
            let dir = tempfile::tempdir().unwrap();
            let a = put(dir.path(), "files/a.jpg", "same");
            let b = put(dir.path(), "files/b.jpg", "same");

            let msg =
                delete_copies_with(dir.path(), &[(b.clone(), 4, a.clone())], &|_, _| {}, change)
                    .unwrap();

            assert!(msg.contains("1 copy kept"), "{msg}");
            assert_eq!(fs::read_to_string(&b).unwrap(), "same");
        }
    }

    #[test]
    fn a_kept_copy_removed_during_delete_keeps_its_twin() {
        let dir = tempfile::tempdir().unwrap();
        let a = put(dir.path(), "files/a.jpg", "same");
        let b = put(dir.path(), "files/b.jpg", "same");
        let remove_kept = |_: &Path, keep: &Path| {
            let _ = fs::remove_file(keep);
        };

        delete_copies_with(
            dir.path(),
            &[(b.clone(), 4, a.clone())],
            &remove_kept,
            &|_| {},
        )
        .unwrap();

        let left: Vec<String> = [&a, &b]
            .iter()
            .filter_map(|p| fs::read_to_string(p).ok())
            .collect();
        assert_eq!(left, ["same"]);
    }

    #[test]
    fn a_copy_that_cannot_be_removed_and_whose_name_was_taken_is_kept_under_another_name() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        let a = put(&folder, "files/a.jpg", "same");
        let b = put(&folder, "files/b.jpg", "same");
        let b_copy = b.clone();
        let just_before = move |_: &Path| {
            let aside = fs::read_dir(b_copy.parent().unwrap())
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| disk::is_staging(&p.file_name().unwrap().to_string_lossy()))
                .unwrap();
            // A folder cannot be removed with remove_file, and a new file takes `b`.
            fs::remove_file(&aside).unwrap();
            fs::create_dir(&aside).unwrap();
            fs::write(aside.join("inside.txt"), "still here").unwrap();
            fs::write(&b_copy, "a new photo").unwrap();
        };

        let got = delete_one(Some(&folder), &b, &a, &|_, _| {}, &just_before);

        match got {
            Deleted::LeftAside(at) => {
                assert!(at.exists(), "{}", at.display());
                assert!(
                    at.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .contains("kept by duplicate finder"),
                    "{}",
                    at.display()
                );
            }
            _ => panic!("a copy that could not be removed was not kept under a visible name"),
        }
        assert_eq!(fs::read_to_string(&b).unwrap(), "a new photo");
    }

    #[test]
    fn a_copy_that_cannot_be_removed_and_whose_name_was_taken_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        let a = put(&folder, "files/a.jpg", "same");
        let b = put(&folder, "files/b.jpg", "same");
        let b_copy = b.clone();
        let just_before = move |_: &Path| {
            let aside = fs::read_dir(b_copy.parent().unwrap())
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| disk::is_staging(&p.file_name().unwrap().to_string_lossy()))
                .unwrap();
            fs::remove_file(&aside).unwrap();
            fs::create_dir(&aside).unwrap();
            fs::write(aside.join("inside.txt"), "still here").unwrap();
            fs::write(&b_copy, "a new photo").unwrap();
        };

        let msg =
            delete_copies_with(&folder, &[(b.clone(), 4, a)], &|_, _| {}, &just_before).unwrap();

        assert!(
            msg.contains("1 copy could not be deleted, and a new file took its name"),
            "{msg}"
        );
        assert!(!msg.contains("changed while being deleted"), "{msg}");
        assert_eq!(fs::read_to_string(&b).unwrap(), "a new photo");
    }

    /// Deletes the changed copy `b` whose name was taken by a new file, returning the backup
    /// folder, the copy's path and the message. `b_rel` is the copy's path inside the backup.
    fn changed_copy_replaced(b_rel: &str) -> (tempfile::TempDir, PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let a = put(dir.path(), "files/a.jpg", "same");
        let b = put(dir.path(), b_rel, "same");
        let changed = |copy: &Path, _: &Path| {
            let aside = fs::read_dir(copy.parent().unwrap())
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| disk::is_staging(&p.file_name().unwrap().to_string_lossy()))
                .unwrap();
            fs::write(aside, "edit").unwrap();
            fs::write(copy, "a new photo").unwrap();
        };

        let msg = delete_copies_with(dir.path(), &[(b.clone(), 4, a)], &changed, &|_| {}).unwrap();

        assert!(msg.contains("1 copy changed while being deleted"), "{msg}");
        assert_eq!(fs::read_to_string(&b).unwrap(), "a new photo");
        (dir, b, msg)
    }

    #[test]
    fn a_changed_copy_whose_name_was_taken_is_kept_under_another_name() {
        let (dir, _b, msg) = changed_copy_replaced("files/b.jpg");

        assert_eq!(fs::read_dir(dir.path().join("files")).unwrap().count(), 3);
        // Kept under a plain name beside it, never a staging name a later backup sweeps away.
        let kept = dir.path().join("files/b (kept by duplicate finder).jpg");
        assert_eq!(fs::read_to_string(&kept).unwrap(), "edit");
        assert!(msg.contains("b (kept by duplicate finder).jpg"), "{msg}");
        let sums = fs::read_to_string(dir.path().join(backup::CHECKSUMS)).unwrap();
        assert!(sums.contains("b (kept by duplicate finder).jpg"), "{sums}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_changed_copy_with_a_long_name_is_kept_under_a_shorter_name_a_backup_leaves_alone() {
        // 238 bytes, as Linux counts them: the most a backup gives a name, near enough.
        let long = format!("files/{}.jpg", "名".repeat(78));
        let (dir, b, _) = changed_copy_replaced(&long);

        let names: Vec<String> = fs::read_dir(dir.path().join("files"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        let kept = names
            .iter()
            .find(|n| n.ends_with(" (kept by duplicate finder).jpg"))
            .unwrap_or_else(|| panic!("{names:?}"));
        assert!(kept.starts_with("名名名") && kept.len() <= 255, "{kept}");
        // A later backup sweeps away whatever is left under a staging name.
        assert!(!names.iter().any(|n| disk::is_staging(n)), "{names:?}");
        let kept = dir.path().join("files").join(kept);
        assert_eq!(fs::read_to_string(&kept).unwrap(), "edit");
        assert_eq!(fs::read_to_string(&b).unwrap(), "a new photo");
    }

    #[test]
    fn a_kept_name_that_is_taken_gets_a_number_and_a_sealed_one_stays_sealed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        password::set_password(root, "pw", password::Scope::All).unwrap();
        let a = store::write_file(root, &root.join("files/a.jpg"), b"x").unwrap();
        put(
            root,
            "files/a (kept by duplicate finder).jpg.pbenc",
            "taken",
        );
        let aside = root.join("files/.p.part");
        crate::disk::rename_patiently(&a, &aside).unwrap();

        let kept = keep_visible(&aside, &a).unwrap();

        assert_eq!(
            kept,
            root.join("files/a (kept by duplicate finder 2).jpg.pbenc")
        );
        // Sealed again for its new name, so it still opens there.
        assert_eq!(*store::read_file(&kept).unwrap(), *b"x");
        assert!(!aside.exists());
        password::forget(root);
    }

    #[test]
    fn a_copy_outside_the_backup_is_never_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let a = put(dir.path(), "files/a.jpg", "same");
        let b = put(elsewhere.path(), "b.jpg", "same");

        let msg = delete_copies(
            dir.path(),
            &[(b.clone(), 4, a.clone()), (a.clone(), 4, a.clone())],
        )
        .unwrap();

        assert!(
            msg.contains("2 copies left alone: they are not inside this backup"),
            "{msg}"
        );
        assert!(a.exists() && b.exists());
    }

    #[test]
    fn put_back_refuses_to_replace_a_file_that_took_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let at = put(dir.path(), "files/.phone-backup-1-0.part", "being moved");
        let path = put(dir.path(), "files/b.jpg", "new photo");

        let e = put_back(&at, &path).unwrap_err();

        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&at).unwrap(), "being moved");
        assert_eq!(fs::read_to_string(&path).unwrap(), "new photo");
    }
}
