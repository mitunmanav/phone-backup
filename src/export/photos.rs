//! Sorting a backup's photos and videos into year and month folders.

use super::photo_date::{extension, file_date, own_date};
use crate::backup::rel;
use crate::disk::Inside;
use crate::disk::{Staged, fold_case};
use crate::job::Msg;
use crate::store::StoredFile;
use crate::words::{count, files};
use crate::{restore, store};
use std::collections::HashSet;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PICTURES: [&str; 8] = ["jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "dng"];
const VIDEOS: [&str; 6] = ["mp4", "mov", "3gp", "mkv", "webm", "avi"];

/// A video, by its name.
pub(crate) fn is_video(path: &Path) -> bool {
    VIDEOS.contains(&extension(path).as_str())
}

/// A photo or video of the backup at `root` that the user would know: not one in a hidden
/// folder, which holds thumbnails, app caches and the phone's trash.
pub(crate) fn is_media(root: &Path, path: &Path) -> bool {
    let hidden = |c: &std::ffi::OsStr| c.to_string_lossy().starts_with('.');
    (is_video(path) || PICTURES.contains(&extension(path).as_str()))
        && !path.strip_prefix(root).unwrap_or(path).iter().any(hidden)
}

/// What [`sort_photos`] did.
#[derive(Debug, Default)]
pub(crate) struct Sorted {
    /// Photos and videos in the export now, copied this time or before.
    pub sorted: usize,
    /// Files that could not be copied, with why.
    pub failed: Vec<(PathBuf, String)>,
    /// What could not be read in the backup, so was not sorted.
    pub unread: Option<String>,
}

impl Sorted {
    /// One sentence about the files that could not be copied, if any.
    pub fn problem(&self) -> Option<String> {
        let (path, why) = self.failed.first()?;
        Some(format!(
            "{} could not be copied, for example {}: {why}.",
            files(self.failed.len()),
            path.display()
        ))
    }
}

/// Puts a copy of each photo and video of the backup in `<to>/<year>/<month>/`, by the photo's
/// own date (see [`own_date`]), or else the date the phone gave the file. The backup's own files are only read:
/// changing an exported copy never changes the backup. A copy already there from an earlier
/// export is kept; a same-named file that is not this photo gets " (2)", " (3)"... instead.
/// A photo that does not match its checksum is not copied: it was damaged after the backup.
/// Err when the backup's files or checksums cannot be read: that is not a backup without photos.
pub(crate) fn sort_photos(
    root: &Path,
    to: &Path,
    report: &dyn Fn(Msg),
    stop: &dyn Fn() -> bool,
) -> Result<Sorted, String> {
    let listing = match restore::backup_listing(root, None) {
        Ok(listing) => listing,
        Err(e) if restore::no_files_saved(&e) => restore::Listing::default(),
        Err(e) => return Err(e),
    };
    let media: Vec<_> = listing
        .files
        .iter()
        .filter(|(p, ..)| is_media(root, p))
        .collect();
    let mut done = Sorted {
        unread: listing.note(),
        ..Sorted::default()
    };
    // Each plain photo is checked against its checksum as it is copied, so one damaged since the
    // backup is not exported as if it were whole. Sealed photos are checked by opening them.
    let sums = restore::backup_sums(root)?;
    let mut taken = HashSet::new();
    // Every photo is read never through a link or junction, even one swapped in after the
    // listing.
    let inside = Inside::new(root);
    for (i, (path, size, mtime)) in media.iter().enumerate() {
        if stop() {
            break;
        }
        if i % 100 == 0 {
            report(Msg::Status(format!(
                "Sorting photos and videos: {} of {}…",
                count(i),
                count(media.len())
            )));
        }
        let taken_on = own_date(&inside, path).or_else(|| file_date(*mtime));
        let dir = match taken_on {
            Some(t) => to.join(t.year.to_string()).join(format!("{:02}", t.month)),
            None => to.join("Unknown date"),
        };
        let time = Some(*mtime)
            .filter(|&secs| secs > 0)
            .and_then(|secs| UNIX_EPOCH.checked_add(Duration::from_secs(secs.unsigned_abs())));
        let listed = sums.as_ref().and_then(|s| s.get(rel(root, path).as_str()));
        let want = store::own_listed_sum(path, listed.map(String::as_str));
        // A file that takes the name between the look and the copy, as a sync app can drop one
        // in, is left as it is: the photo goes under the next free name.
        let mut tries: u8 = 0;
        let copied = loop {
            tries = tries.saturating_add(1);
            let one = match crate::disk::no_link_below(root, &dir) {
                true => target(&dir, path, *size, time, &mut taken, &|p| fs::metadata(p)).and_then(
                    |(target, there)| match there {
                        true => Ok(()),
                        false => fs::create_dir_all(&dir)
                            .and_then(|()| copy_out(&inside, path, &target, time, want)),
                    },
                ),
                false => Err(io::Error::other(crate::disk::LINK_IN_THE_WAY)),
            };
            match one {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries < 3 => {}
                done_one => break done_one,
            }
        };
        if let Err(e) = copied {
            done.failed.push((path.clone(), e.to_string()));
            continue;
        }
        done.sorted = done.sorted.saturating_add(1);
    }
    Ok(done)
}

/// Where a photo goes in `dir`, and whether an earlier export already put it there. Names
/// are tried in turn: `a.jpg`, `a (2).jpg`... A name another file took in this export, or a
/// file there that is not this photo, moves on to the next name. Same size and time is not
/// enough: the contents are compared too, so a different photo is never taken as exported.
/// Only "not found" makes a name free: a name `look` cannot check is an error, so a file
/// there is never written over.
fn target(
    dir: &Path,
    path: &Path,
    size: u64,
    time: Option<SystemTime>,
    taken: &mut HashSet<String>,
    look: &dyn Fn(&Path) -> io::Result<fs::Metadata>,
) -> io::Result<(PathBuf, bool)> {
    // A sealed photo is exported opened, under its own name.
    let plain = store::plain_path(path);
    let stem = plain.file_stem().unwrap_or_default().to_string_lossy();
    let ext = plain.extension().map(|e| e.to_string_lossy());
    let mut n: usize = 1;
    loop {
        let name = match (n, &ext) {
            (1, _) => plain
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            (_, Some(ext)) => format!("{stem} ({n}).{ext}"),
            (_, None) => format!("{stem} ({n})"),
        };
        n = n.saturating_add(1);
        let target = dir.join(&name);
        if !taken.insert(fold_case(&target.to_string_lossy())) {
            continue;
        }
        match look(&target) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((target, false)),
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("cannot check {}: {e}", target.display()),
                ));
            }
            Ok(m)
                if m.is_file()
                    && m.len() == size
                    && same_time(m.modified().ok(), time)
                    && same_photo(path, &target) =>
            {
                return Ok((target, true));
            }
            // Someone else's file, or an older version of this photo: left as it is.
            Ok(_) => {
                taken.remove(&fold_case(&target.to_string_lossy()));
            }
        }
    }
}

/// True when two file times are the same to within 2 seconds, the step FAT drives keep. A
/// backup file with no time (`b`) matches any: size and contents decide alone.
fn same_time(a: Option<SystemTime>, b: Option<SystemTime>) -> bool {
    match (a, b) {
        (_, None) => true,
        (Some(a), Some(b)) => {
            let gap = a.duration_since(b).or_else(|_| b.duration_since(a));
            gap.is_ok_and(|d| d <= Duration::from_secs(2))
        }
        (None, Some(_)) => false,
    }
}

/// True when `existing` holds exactly the backup file `src`, opened if sealed. Reading stops
/// at the first difference.
fn same_photo(src: &Path, existing: &Path) -> bool {
    store::same_contents(
        &StoredFile::at(src),
        &StoredFile::Plain(existing.to_path_buf()),
    )
}

/// How much of a file is read and written at a time when it is copied out.
const COPY_BUFFER: usize = 256 * 1024;

/// Copies a backup file, opened if sealed, to `dest` under a side name first, with the file
/// time `time`, never over a file that has the name. A file is never linked to the backup's own
/// copy, and never read through a link.
/// With `want`, the file's SHA-256 in the backup's checksums, a copy that does not match it is
/// not kept: the file was damaged after the backup.
fn copy_out(
    inside: &Inside,
    src: &Path,
    dest: &Path,
    time: Option<SystemTime>,
    want: Option<&str>,
) -> io::Result<()> {
    let mut staged = Staged::new(dest)?;
    {
        let mut w = BufWriter::with_capacity(COPY_BUFFER, staged.file()?);
        let (mut from, sum) = StoredFile::at(src).open_hashed_inside(inside)?;
        io::copy(&mut from, &mut w)?;
        w.flush()?;
        if want.is_some_and(|want| !sum.hex().eq_ignore_ascii_case(want)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "it does not match its checksum, so it was damaged after the backup; Verify tells more",
            ));
        }
    }
    if let Some(time) = time {
        staged.file()?.set_modified(time)?;
    }
    staged.commit_new()
}

/// `sort_photos` for tests in other modules.
#[cfg(test)]
pub(crate) fn sort_photos_for_test(root: &Path, to: &Path) {
    let done = sort_photos(root, to, &|_| {}, &|| false).unwrap();
    assert!(done.failed.is_empty(), "{:?}", done.failed);
}

#[cfg(test)]
mod tests {
    use super::super::photo_date::tests::jpg_with_exif;
    use super::*;
    use crate::password;

    fn never() -> bool {
        false
    }

    /// A photo folder swapped for a link after the backup was listed: what is there is not
    /// copied out, nor read for its date.
    #[test]
    fn a_photo_reached_through_a_link_is_not_copied_out() {
        let (dir, outside, to) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let camera = dir.path().join("files").join("DCIM");
        fs::create_dir_all(&camera).unwrap();
        fs::write(outside.path().join("a.jpg"), "not the backup's").unwrap();
        crate::disk::link_folder(outside.path(), &camera.join("Camera"));
        let photo = camera.join("Camera").join("a.jpg");
        let inside = crate::disk::Inside::new(dir.path());

        assert!(own_date(&inside, &photo).is_none());
        assert!(copy_out(&inside, &photo, &to.path().join("a.jpg"), None, None).is_err());
        assert!(!to.path().join("a.jpg").exists());
    }

    fn set_time(path: &Path, secs: u64) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn photo_export_of_an_unreadable_backup_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("files/DCIM")).unwrap();
        fs::write(root.path().join("files/DCIM/a.jpg"), "one").unwrap();
        fs::write(root.path().join(crate::backup::RENAMED), [0xff]).unwrap();

        let e = sort_photos(root.path(), &root.path().join("out"), &|_| {}, &never).unwrap_err();

        assert!(e.contains(crate::backup::RENAMED), "{e}");
    }

    #[test]
    fn a_backup_without_phone_files_has_no_photos_to_sort() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("data")).unwrap();

        let done = sort_photos(root.path(), &root.path().join("out"), &|_| {}, &never).unwrap();

        assert_eq!(done.sorted, 0);
    }

    #[test]
    fn sorts_photos_by_month_without_touching_the_backup() {
        let root = tempfile::tempdir().unwrap();
        let camera = root.path().join("files/DCIM/Camera");
        let pictures = root.path().join("files/Pictures");
        fs::create_dir_all(camera.join(".thumbnails")).unwrap();
        fs::create_dir_all(&pictures).unwrap();
        fs::write(camera.join("a.jpg"), "one").unwrap();
        fs::write(pictures.join("A.JPG"), "two").unwrap();
        fs::write(camera.join(".thumbnails/t.jpg"), "x").unwrap();
        fs::write(camera.join("notes.txt"), "x").unwrap();
        // 2026-01-15 12:00 UTC: mid-month, so any time zone gives January.
        set_time(&camera.join("a.jpg"), 1_768_478_400);
        set_time(&pictures.join("A.JPG"), 1_768_478_400);
        let to = root.path().join("exports/photos");

        let first = sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        assert_eq!(first.sorted, 2);
        assert_eq!(names_in(&to.join("2026/01")), ["A (2).JPG", "a.jpg"]);
        assert_eq!(fs::read_to_string(camera.join("a.jpg")).unwrap(), "one");
    }

    #[test]
    fn a_name_that_cannot_be_checked_is_not_taken_as_free() {
        let dir = tempfile::tempdir().unwrap();
        let denied = |_: &Path| -> io::Result<fs::Metadata> {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        };

        let found = target(
            dir.path(),
            Path::new("a.jpg"),
            3,
            None,
            &mut HashSet::new(),
            &denied,
        );

        let e = found.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        assert!(e.to_string().contains("a.jpg"), "{e}");
    }

    #[test]
    fn a_photo_damaged_since_the_backup_is_not_exported() {
        let root = tempfile::tempdir().unwrap();
        let camera = root.path().join("files/DCIM");
        fs::create_dir_all(&camera).unwrap();
        let (bad, good) = (camera.join("a.jpg"), camera.join("b.jpg"));
        fs::write(&bad, "one").unwrap();
        fs::write(&good, "two").unwrap();
        let both = [bad.clone(), good.clone()];
        crate::backup::update_sums(root.path(), &both, &both, &|_| {}).unwrap();
        // The disk changed a byte of a.jpg after the backup checked it.
        fs::write(&bad, "onE").unwrap();
        let to = root.path().join("exports/photos");

        let done = sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        assert_eq!(done.sorted, 1);
        assert_eq!(done.failed.len(), 1, "{:?}", done.failed);
        assert_eq!(done.failed[0].0, bad);
        assert!(done.failed[0].1.contains("checksum"), "{:?}", done.failed);
        let exported: Vec<_> = crate::disk::walk(&to, |_| false).files;
        assert_eq!(exported.len(), 1, "only b.jpg is exported");
    }

    /// A file that took the name after it was found free, as a sync app can drop one in, is
    /// never written over.
    #[test]
    fn an_export_never_writes_over_a_file_that_took_its_name() {
        let (dir, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let photo = dir.path().join("files/DCIM/a.jpg");
        fs::create_dir_all(photo.parent().unwrap()).unwrap();
        fs::write(&photo, "the backup's").unwrap();
        let theirs = to.path().join("a.jpg");
        fs::write(&theirs, "someone else's").unwrap();
        let inside = crate::disk::Inside::new(dir.path());

        let e = copy_out(&inside, &photo, &theirs, None, None).unwrap_err();

        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "someone else's");
        assert_eq!(names_in(to.path()), ["a.jpg"]);
    }

    #[test]
    fn a_second_export_adds_nothing() {
        let root = tempfile::tempdir().unwrap();
        let camera = root.path().join("files/DCIM");
        fs::create_dir_all(&camera).unwrap();
        fs::write(camera.join("a.jpg"), "one").unwrap();
        set_time(&camera.join("a.jpg"), 1_768_478_400);
        let to = root.path().join("exports/photos");
        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        let again = sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        assert_eq!(again.sorted, 1);
        assert_eq!(names_in(&to.join("2026/01")), ["a.jpg"]);
    }

    #[test]
    fn a_different_photo_with_the_same_name_size_and_time_is_still_exported() {
        let root = tempfile::tempdir().unwrap();
        let camera = root.path().join("files/DCIM");
        fs::create_dir_all(&camera).unwrap();
        fs::write(camera.join("a.jpg"), "one").unwrap();
        set_time(&camera.join("a.jpg"), 1_768_478_400);
        let to = root.path().join("exports/photos");
        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();
        // Another photo, same size and time: only its bytes tell it apart.
        fs::write(camera.join("a.jpg"), "two").unwrap();
        set_time(&camera.join("a.jpg"), 1_768_478_400);

        let again = sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        let month = to.join("2026/01");
        assert_eq!(again.sorted, 1);
        assert_eq!(names_in(&month), ["a (2).jpg", "a.jpg"]);
        assert_eq!(fs::read_to_string(month.join("a.jpg")).unwrap(), "one");
        assert_eq!(fs::read_to_string(month.join("a (2).jpg")).unwrap(), "two");
    }

    #[test]
    fn a_sealed_photo_exported_before_is_not_exported_again() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::create_dir_all(root.join("files/DCIM")).unwrap();
        password::set_password(root, "pw", password::Scope::All).unwrap();
        let sealed = store::write_file(root, &root.join("files/DCIM/a.jpg"), b"one").unwrap();
        set_time(&sealed, 1_768_478_400);
        let to = root.join("exports/photos");
        sort_photos(root, &to, &|_| {}, &never).unwrap();

        let again = sort_photos(root, &to, &|_| {}, &never).unwrap();
        password::forget(root);

        assert!(again.failed.is_empty(), "{:?}", again.failed);
        assert_eq!(names_in(&to.join("2026/01")), ["a.jpg"]);
    }

    #[test]
    fn editing_an_export_leaves_the_backup_as_it_was() {
        let root = tempfile::tempdir().unwrap();
        let camera = root.path().join("files/DCIM");
        fs::create_dir_all(&camera).unwrap();
        fs::write(camera.join("a.jpg"), "one").unwrap();
        set_time(&camera.join("a.jpg"), 1_768_478_400);
        let to = root.path().join("exports/photos");
        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        let mut exported = fs::File::options()
            .append(true)
            .open(to.join("2026/01/a.jpg"))
            .unwrap();
        exported.write_all(b" edited").unwrap();

        assert_eq!(fs::read_to_string(camera.join("a.jpg")).unwrap(), "one");
    }

    #[test]
    fn a_photo_changed_in_the_backup_is_exported_again() {
        let root = tempfile::tempdir().unwrap();
        let camera = root.path().join("files/DCIM");
        fs::create_dir_all(&camera).unwrap();
        fs::write(camera.join("a.jpg"), "one").unwrap();
        set_time(&camera.join("a.jpg"), 1_768_478_400);
        let to = root.path().join("exports/photos");
        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();
        fs::write(camera.join("a.jpg"), "newer").unwrap();
        set_time(&camera.join("a.jpg"), 1_768_478_500);

        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        let month = to.join("2026/01");
        assert_eq!(names_in(&month), ["a (2).jpg", "a.jpg"]);
        assert_eq!(
            fs::read_to_string(month.join("a (2).jpg")).unwrap(),
            "newer"
        );
    }

    #[test]
    fn a_new_photo_does_not_shift_the_names_of_earlier_ones() {
        let root = tempfile::tempdir().unwrap();
        let files = root.path().join("files");
        fs::create_dir_all(files.join("DCIM")).unwrap();
        fs::write(files.join("DCIM/a.jpg"), "dcim").unwrap();
        set_time(&files.join("DCIM/a.jpg"), 1_768_478_400);
        let to = root.path().join("exports/photos");
        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();
        // Sorts before DCIM, so it is looked at first.
        fs::create_dir_all(files.join("Album")).unwrap();
        fs::write(files.join("Album/a.jpg"), "album").unwrap();
        set_time(&files.join("Album/a.jpg"), 1_768_478_400);

        let again = sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        let month = to.join("2026/01");
        assert_eq!(again.sorted, 2);
        assert_eq!(fs::read_to_string(month.join("a.jpg")).unwrap(), "dcim");
        assert_eq!(
            fs::read_to_string(month.join("a (2).jpg")).unwrap(),
            "album"
        );
    }

    #[test]
    fn a_photo_without_a_file_time_has_an_unknown_date() {
        let root = tempfile::tempdir().unwrap();
        let camera = root.path().join("files/DCIM");
        fs::create_dir_all(&camera).unwrap();
        fs::write(camera.join("a.png"), "one").unwrap();
        set_time(&camera.join("a.png"), 0);
        let to = root.path().join("exports/photos");

        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        assert_eq!(names_in(&to), ["Unknown date"]);
    }

    #[test]
    fn a_photo_without_a_file_time_is_exported_once() {
        let root = tempfile::tempdir().unwrap();
        let camera = root.path().join("files/DCIM");
        fs::create_dir_all(&camera).unwrap();
        fs::write(camera.join("a.png"), "one").unwrap();
        set_time(&camera.join("a.png"), 0);
        let to = root.path().join("exports/photos");
        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        let again = sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        assert_eq!(again.sorted, 1);
        assert_eq!(names_in(&to.join("Unknown date")), ["a.png"]);
    }

    #[test]
    fn a_photo_is_sorted_by_the_date_it_was_taken() {
        let root = tempfile::tempdir().unwrap();
        let camera = root.path().join("files/DCIM");
        fs::create_dir_all(&camera).unwrap();
        fs::write(camera.join("a.jpg"), jpg_with_exif("2019:05:01 10:00:00")).unwrap();
        set_time(&camera.join("a.jpg"), 1_768_478_400);
        let to = root.path().join("exports/photos");

        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        assert_eq!(names_in(&to.join("2019/05")), ["a.jpg"]);
    }

    #[test]
    fn stop_ends_the_sorting() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("files")).unwrap();
        fs::write(root.path().join("files/a.jpg"), "one").unwrap();

        let done = sort_photos(root.path(), &root.path().join("out"), &|_| {}, &|| true).unwrap();

        assert_eq!(done.sorted, 0);
        assert!(!root.path().join("out").exists());
    }

    /// A file bigger than the copy buffer, plain or sealed, comes out byte for byte, and
    /// passes its checksum.
    #[test]
    fn a_big_photo_is_copied_out_byte_for_byte() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::create_dir_all(root.join("files/DCIM")).unwrap();
        let bytes: Vec<u8> = (0..COPY_BUFFER as u64 * 3 + 7)
            .map(|i| (i * 31 % 251) as u8)
            .collect();
        let want: String = <sha2::Sha256 as sha2::Digest>::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let plain = root.join("files/DCIM/plain.jpg");
        fs::write(&plain, &bytes).unwrap();
        password::set_password(root, "pw", password::Scope::All).unwrap();
        let sealed = store::write_file(root, &root.join("files/DCIM/sealed.jpg"), &bytes).unwrap();
        assert!(store::is_sealed(&sealed));
        let inside = crate::disk::Inside::new(root);

        for (src, name) in [(&plain, "plain.jpg"), (&sealed, "sealed.jpg")] {
            let dest = root.join(name);
            copy_out(&inside, src, &dest, None, Some(&want)).unwrap();
            assert!(fs::read(&dest).unwrap() == bytes, "{name}");
        }
        password::forget(root);
    }

    #[test]
    fn a_sealed_photo_is_exported_opened() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::create_dir_all(root.join("files/DCIM")).unwrap();
        password::set_password(root, "pw", password::Scope::All).unwrap();
        let photo = root.join("files/DCIM/a.jpg");
        let sealed =
            store::write_file(root, &photo, &jpg_with_exif("2020:02:03 00:00:00")).unwrap();
        assert!(store::is_sealed(&sealed));
        let to = root.join("exports/photos");

        let done = sort_photos(root, &to, &|_| {}, &never).unwrap();

        assert!(done.failed.is_empty(), "{:?}", done.failed);
        let copy = fs::read(to.join("2020/02/a.jpg")).unwrap();
        assert_eq!(copy, jpg_with_exif("2020:02:03 00:00:00"));
        password::forget(root);
    }
}
