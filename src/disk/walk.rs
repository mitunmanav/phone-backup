//! One way to list the files in a folder tree. It never follows a symbolic link or a Windows
//! junction, so a link can not loop the walk or lead it outside the folder, and it skips this
//! app's own unfinished copies and staging folders (see [`super::staging`]). Everything else is
//! listed, hidden (dot) files and phone files and folders that end in `.part` included.

use super::staging::is_staging;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// A file found by [`walk`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Full path on this computer.
    pub path: PathBuf,
    /// Path from the walked folder, with `/` between parts on every system.
    pub rel: String,
    /// Size in bytes.
    pub len: u64,
    /// Seconds since 1970 of its last change, or 0 when unknown: what the folder listing
    /// gave, so the file is not asked again.
    pub mtime: i64,
}

/// What [`walk`] found, and the folders it could not read, so a caller can tell an empty
/// folder from one it could not see.
#[derive(Debug, Default)]
pub struct Walk {
    pub files: Vec<Found>,
    /// Folders (or entries) that failed to read, with the error.
    pub errors: Vec<(PathBuf, io::Error)>,
    /// Links and junctions that were left alone.
    pub links: Vec<PathBuf>,
}

/// Lists every file under `root`, sorted by `rel`. `skip_dir` gets each folder's path from
/// `root` (e.g. `"history"`) and may leave it out with everything inside.
pub fn walk(root: &Path, skip_dir: impl Fn(&str) -> bool + Sync) -> Walk {
    let mut out = Walk::default();
    let mut level = vec![(root.to_path_buf(), String::new())];
    let read_one = |(dir, rel): &(PathBuf, String)| read_folder(dir, rel, &skip_dir);
    let threads = std::cell::LazyCell::new(|| super::walk_threads(root));
    // A level of folders at a time, several folders at once where the drive gains from it.
    while !level.is_empty() {
        let read = match level.as_slice() {
            [one] => vec![read_one(one)],
            all => crate::job::par_map_on(*threads, all, read_one, &mut |_| {}),
        };
        level.clear();
        for (found, folders) in read {
            out.files.extend(found.files);
            out.errors.extend(found.errors);
            out.links.extend(found.links);
            level.extend(folders);
        }
    }
    out.files.sort_unstable_by(|a, b| a.rel.cmp(&b.rel));
    out
}

/// What [`walk`] finds in the folder `dir` itself, whose path from the walked folder is `rel`,
/// and the folders in it to read next, each with its path from the walked folder.
fn read_folder(
    dir: &Path,
    rel: &str,
    skip_dir: &impl Fn(&str) -> bool,
) -> (Walk, Vec<(PathBuf, String)>) {
    let mut out = Walk::default();
    let mut folders = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            out.errors.push((dir.to_path_buf(), e));
            return (out, folders);
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                out.errors.push((dir.to_path_buf(), e));
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        // DirEntry::file_type does not follow links; on Windows a junction reads as a link.
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(e) => {
                out.errors.push((entry.path(), e));
                continue;
            }
        };
        if kind.is_symlink() {
            out.links.push(entry.path());
        } else if kind.is_dir() {
            if !is_staging(&name) && !skip_dir(&child) {
                folders.push((entry.path(), child));
            }
        } else if !is_staging(&name) {
            match entry.metadata() {
                Ok(meta) => out.files.push(Found {
                    path: entry.path(),
                    rel: child,
                    len: meta.len(),
                    mtime: seconds(&meta),
                }),
                Err(e) => out.errors.push((entry.path(), e)),
            }
        }
    }
    (out, folders)
}

/// Seconds since 1970 of the last change `meta` gives, or 0 when unknown.
fn seconds(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rels(walk: &Walk) -> Vec<&str> {
        walk.files.iter().map(|f| f.rel.as_str()).collect()
    }

    #[test]
    fn lists_hidden_and_part_files_but_not_staging_copies() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/.hidden")).unwrap();
        fs::write(dir.path().join("a/.hidden/x"), "1").unwrap();
        fs::write(dir.path().join("a/clip.mp4.part"), "22").unwrap();
        fs::write(dir.path().join("a/.phone-backup-1-0.part"), "").unwrap();
        let walk = walk(dir.path(), |_| false);
        assert_eq!(rels(&walk), ["a/.hidden/x", "a/clip.mp4.part"]);
        assert_eq!(walk.files[1].len, 2);
        assert!(walk.errors.is_empty());
    }

    #[test]
    fn each_file_comes_with_its_time_as_the_file_itself_gives_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/x.jpg");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "1").unwrap();
        let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(when)
            .unwrap();

        let walk = walk(dir.path(), |_| false);

        assert_eq!(walk.files[0].mtime, 1_600_000_000);
        assert_eq!(
            walk.files[0].mtime,
            super::seconds(&fs::metadata(&path).unwrap())
        );
    }

    #[test]
    fn skips_staging_folders_but_not_a_phone_folder_ending_in_part() {
        let dir = tempfile::tempdir().unwrap();
        for p in [".phone-backup-pulling.part/a.jpg", "files/old.part/b.jpg"] {
            let path = dir.path().join(p);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "1").unwrap();
        }
        let walk = walk(dir.path(), |_| false);
        assert_eq!(rels(&walk), ["files/old.part/b.jpg"]);
    }

    #[test]
    fn skips_the_folders_asked() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("history/run")).unwrap();
        fs::create_dir_all(dir.path().join("files")).unwrap();
        fs::write(dir.path().join("history/run/old"), "").unwrap();
        fs::write(dir.path().join("files/new"), "").unwrap();
        let walk = walk(dir.path(), |rel| rel == "history");
        assert_eq!(rels(&walk), ["files/new"]);
    }

    #[test]
    fn reports_a_missing_folder() {
        let dir = tempfile::tempdir().unwrap();
        let walk = walk(&dir.path().join("gone"), |_| false);
        assert!(walk.files.is_empty());
        assert_eq!(walk.errors.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_links() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), "").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        std::os::unix::fs::symlink(dir.path(), dir.path().join("loop")).unwrap();
        let walk = walk(dir.path(), |_| false);
        assert!(walk.files.is_empty());
        assert_eq!(walk.links.len(), 2);
    }

    /// Timing runs: `cargo speed`.
    mod speed {
        use super::*;
        use std::time::Instant;

        /// A walk of 50,000 files in 50 folders, as the start of a backup makes.
        #[test]
        #[ignore = "timing run"]
        fn walk_of_50_000_files() {
            let dir = tempfile::tempdir().unwrap();
            for i in 0..50_000 {
                let sub = dir.path().join(format!("{:02}", i / 1000));
                if i % 1000 == 0 {
                    fs::create_dir_all(&sub).unwrap();
                }
                fs::write(sub.join(format!("IMG_{i:05}.jpg")), "x").unwrap();
            }

            let mut took: Vec<_> = (0..5)
                .map(|_| {
                    let started = Instant::now();
                    assert_eq!(walk(dir.path(), |_| false).files.len(), 50_000);
                    started.elapsed()
                })
                .collect();

            took.sort();
            println!("walk: 50,000 files in {:?} (median of 5)", took[2]);
        }
    }
}
