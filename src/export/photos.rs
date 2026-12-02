//! Sorting a backup's photos and videos into year and month folders.

use super::time::time;
use crate::job::{self, Msg};
use crate::words::count;
use crate::{restore, store};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::UNIX_EPOCH;

pub(crate) const MEDIA: [&str; 14] = [
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "dng", "mp4", "mov", "3gp", "mkv", "webm",
    "avi",
];

/// Puts each photo and video of the backup in `<to>/<year>/<month>/`, by the date the phone
/// gave the file. Uses hard links: no extra space, and the backup's own files stay as they are.
/// Returns how many files are sorted.
pub(crate) fn sort_photos(root: &Path, to: &Path, report: &dyn Fn(Msg)) -> Result<usize, String> {
    let all = restore::backup_files(root, None).unwrap_or_default();
    let media: Vec<_> = all
        .iter()
        .map(|(p, ..)| p)
        .filter(|p| {
            let ext = store::plain_path(p)
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase());
            ext.is_some_and(|e| MEDIA.contains(&e.as_str()))
                // Hidden folders hold thumbnails and app caches.
                && !p.strip_prefix(root).unwrap_or(p).iter().any(|c| c.to_string_lossy().starts_with('.'))
        })
        .collect();
    let mut taken = HashSet::new();
    for (i, path) in media.iter().enumerate() {
        if job::STOP.load(Ordering::Relaxed) {
            return Ok(i);
        }
        if i % 100 == 0 {
            report(Msg::Status(format!(
                "Sorting photos and videos: {} of {}…",
                count(i),
                count(media.len())
            )));
        }
        let ms = fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as i64);
        let dir = match time(ms, true) {
            Some([y, m, ..]) => to.join(y.to_string()).join(format!("{m:02}")),
            None => to.join("Unknown date"),
        };
        // shortcut: names are given in path order, so a same-named file added by a later backup
        // can shift which file gets " (2)"; fine while exports are rebuilt by hand when needed.
        // A sealed photo is exported opened, under its own name.
        let plain = store::plain_path(path);
        let stem = plain.file_stem().unwrap_or_default().to_string_lossy();
        let ext = plain.extension().unwrap_or_default().to_string_lossy();
        let mut target = dir.join(plain.file_name().unwrap_or_default());
        let mut n = 1;
        while !taken.insert(target.to_string_lossy().to_lowercase()) {
            n += 1;
            target = dir.join(format!("{stem} ({n}).{ext}"));
        }
        if target.exists() {
            continue;
        }
        fs::create_dir_all(&dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
        // Drives without hard links (FAT, exFAT, network shares) get a copy instead.
        let copied = if store::is_sealed(path) {
            store::copy_plain(path, &target, None).map(|_| ())
        } else if fs::hard_link(path, &target).is_ok() {
            Ok(())
        } else {
            fs::copy(path, &target).map(|_| ())
        };
        if let Err(e) = copied {
            // A half copy would be skipped as done by the next export.
            let _ = fs::remove_file(&target);
            return Err(format!("Cannot copy {}: {e}", path.display()));
        }
    }
    Ok(media.len())
}

/// `sort_photos` for tests in other modules.
#[cfg(test)]
pub(crate) fn sort_photos_for_test(root: &Path, to: &Path) {
    sort_photos(root, to, &|_| {}).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::EXPORTS;

    #[test]
    fn sorts_photos_by_month_without_touching_the_backup() {
        let root = std::env::temp_dir().join(format!("pb-export-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let camera = root.join("files").join("DCIM").join("Camera");
        fs::create_dir_all(camera.join(".thumbnails")).unwrap();
        fs::create_dir_all(root.join("files").join("Pictures")).unwrap();
        fs::write(camera.join("a.jpg"), "one").unwrap();
        fs::write(root.join("files").join("Pictures").join("A.JPG"), "two").unwrap();
        fs::write(camera.join(".thumbnails").join("t.jpg"), "x").unwrap();
        fs::write(camera.join("notes.txt"), "x").unwrap();
        let to = root.join(EXPORTS).join("photos");
        assert_eq!(sort_photos(&root, &to, &|_| {}).unwrap(), 2);
        // Run twice: nothing is added the second time.
        assert_eq!(sort_photos(&root, &to, &|_| {}).unwrap(), 2);
        // Both files were written just now, so they share one year and one month folder.
        let only = |dir: &Path| {
            let all: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            assert_eq!(all.len(), 1);
            all[0].clone()
        };
        let mut names: Vec<String> = fs::read_dir(only(&only(&to)))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["A (2).JPG", "a.jpg"]);
        assert_eq!(fs::read_to_string(camera.join("a.jpg")).unwrap(), "one");
        let _ = fs::remove_dir_all(&root);
    }
}
