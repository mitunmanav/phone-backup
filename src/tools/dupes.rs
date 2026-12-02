//! Finding identical files in a backup and deleting the extra copies.

use super::STOP;
use crate::words::{files, size};
use crate::{backup, disk, job, restore, store, words};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Identical files in the backup's photos and files: same size first, then the same SHA-256.
/// Stops when the Tools page's Stop button is pressed.
pub fn duplicates(folder: &Path, say: &dyn Fn(String)) -> Result<Vec<Vec<(PathBuf, u64)>>, String> {
    duplicates_until(folder, say, &|| STOP.load(Ordering::Relaxed))
}

/// [`duplicates`], ending early when `stop` answers true.
fn duplicates_until(
    folder: &Path,
    say: &dyn Fn(String),
    stop: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<Vec<(PathBuf, u64)>>, String> {
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    for (path, n, _) in restore::backup_files(folder, None)? {
        if n > 0 {
            by_size.entry(n).or_default().push(path);
        }
    }
    // Only files that share their size with another can have a twin, so only those are read.
    let same: Vec<(PathBuf, u64)> = by_size
        .into_iter()
        .filter(|(_, p)| p.len() > 1)
        .flat_map(|(n, paths)| paths.into_iter().map(move |p| (p, n)))
        .collect();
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
            g.sort();
            g.into_iter().map(|p| (p, n)).collect()
        })
        .collect();
    let waste = |g: &Vec<(PathBuf, u64)>| g[0].1 * (g.len() as u64 - 1);
    groups.sort_by(|a, b| waste(b).cmp(&waste(a)).then_with(|| a[0].0.cmp(&b[0].0)));
    Ok(groups)
}

/// Deletes the ticked copies from the backup on this computer, and their checksums, so
/// Verify does not call them missing. Each comes with a copy that stays; a file whose contents
/// no longer match that copy (a backup ran since the search) is kept.
pub fn delete_copies(folder: &Path, paths: &[(PathBuf, u64, PathBuf)]) -> Result<String, String> {
    let (mut gone, mut bytes, mut failed, mut differ) = (0, 0, 0, 0);
    for (path, n, keep) in paths {
        if !same_contents(path, keep) {
            differ += 1;
            continue;
        }
        match fs::remove_file(path) {
            Ok(()) => {
                gone += 1;
                bytes += n;
            }
            Err(_) => failed += 1,
        }
    }
    // Drops the sums of files no longer in the folder; hashes nothing.
    let sums = backup::update_sums(folder, &[], &[], &|_| {});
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
    if let Err(e) = sums {
        msg += &format!(
            " The checksum file could not be updated ({e}), so Verify may call the deleted copies missing."
        );
    }
    Ok(msg)
}

/// True when both backup files hold the same contents. A sealed file is compared by the file
/// inside it, since sealing the same file twice never gives the same bytes.
fn same_contents(a: &Path, b: &Path) -> bool {
    if !store::is_sealed(a) && !store::is_sealed(b) {
        return disk::same_file(a, b);
    }
    match (store::plain_sha256(a), store::plain_sha256(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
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
    use super::*;
    use crate::password;

    fn put(root: &Path, rel: &str, body: &str) -> PathBuf {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        path
    }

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

        let groups = duplicates_until(root, &|_| {}, &|| false).unwrap();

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

        let groups = duplicates_until(root, &|_| {}, &|| false).unwrap();
        let msg = delete_copies(root, &[(b.clone(), 4, a.clone())]).unwrap();
        password::forget(root);

        assert_eq!(groups.len(), 1);
        assert!(msg.starts_with("Deleted 1 copy from the backup"), "{msg}");
        assert!(!b.exists() && a.exists());
    }
}
