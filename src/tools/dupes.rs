//! Finding identical files in a backup and deleting the extra copies.

use super::STOP;
use crate::words::{files, size};
use crate::{backup, disk, job, restore, store, words};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Identical files in the backup's photos and files: same size first, then the same SHA-256.
pub fn duplicates(folder: &Path, say: &dyn Fn(String)) -> Result<Vec<Vec<(PathBuf, u64)>>, String> {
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
        |(path, _)| {
            (!STOP.load(Ordering::Relaxed))
                .then(|| store::plain_sha256(path).ok())
                .flatten()
        },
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
    if STOP.load(Ordering::Relaxed) {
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
/// Verify does not call them missing. Each comes with a copy that stays; a file whose bytes no
/// longer match that copy (a backup ran since the search) is kept.
pub fn delete_copies(folder: &Path, paths: &[(PathBuf, u64, PathBuf)]) -> Result<String, String> {
    let (mut gone, mut bytes, mut failed, mut differ) = (0, 0, 0, 0);
    for (path, n, keep) in paths {
        if !disk::same_file(path, keep) {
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

    #[test]
    fn finds_twins_and_deletes_only_true_copies() {
        let root = std::env::temp_dir().join(format!("pb-twins-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("files/DCIM");
        fs::create_dir_all(&dir).unwrap();
        for (name, body) in [
            ("a.jpg", "same"),
            ("b.jpg", "same"),
            ("c.jpg", "diff"),
            ("d.jpg", "x"),
        ] {
            fs::write(dir.join(name), body).unwrap();
        }
        let groups = duplicates(&root, &|_| {}).unwrap();
        assert_eq!(groups.len(), 1);
        let names: Vec<_> = groups[0]
            .iter()
            .map(|(p, _)| p.file_name().unwrap())
            .collect();
        assert_eq!(names, ["a.jpg", "b.jpg"]);
        // b.jpg changed after the search: it is no longer a copy of a.jpg, so it stays.
        fs::write(dir.join("b.jpg"), "new!").unwrap();
        let msg = delete_copies(&root, &[(dir.join("b.jpg"), 4, dir.join("a.jpg"))]).unwrap();
        let kept = dir.join("b.jpg").exists();
        fs::write(dir.join("b.jpg"), "same").unwrap();
        delete_copies(&root, &[(dir.join("b.jpg"), 4, dir.join("a.jpg"))]).unwrap();
        let gone = !dir.join("b.jpg").exists() && dir.join("a.jpg").exists();
        fs::remove_dir_all(&root).unwrap();
        assert!(kept, "{msg}");
        assert!(msg.contains("1 copy kept"), "{msg}");
        assert!(gone);
    }

    #[test]
    fn finds_identical_files_only() {
        let dir = std::env::temp_dir().join(format!("pb-dupes-{}", std::process::id()));
        let f = dir.join("files");
        fs::create_dir_all(f.join("b")).unwrap();
        fs::write(f.join("a.jpg"), "same").unwrap();
        fs::write(f.join("b").join("a copy.jpg"), "same").unwrap();
        fs::write(f.join("other.jpg"), "diff").unwrap(); // same size, other bytes
        fs::write(f.join("empty1"), "").unwrap();
        fs::write(f.join("empty2"), "").unwrap();
        let groups = duplicates(&dir, &|_| {}).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 2);
        assert!(groups[0][0].0.ends_with("a.jpg"));
    }
}
