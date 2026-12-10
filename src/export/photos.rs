//! Sorting a backup's photos and videos into year and month folders.

use super::time::local;
use crate::disk::Staged;
use crate::job::{LOCKED, Msg};
use crate::password::{self, crypt};
use crate::words::{count, files};
use crate::{restore, store};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) const MEDIA: [&str; 14] = [
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "dng", "mp4", "mov", "3gp", "mkv", "webm",
    "avi",
];

/// Photos whose own date (Exif) is read: it stays right when the file's time was reset by a
/// copy or a move to a new phone.
const EXIF: [&str; 6] = ["jpg", "jpeg", "heic", "heif", "dng", "tif"];

/// How much of a photo is read for its date; a JPG keeps its Exif within its first 64 KB.
const HEAD: u64 = 65_536;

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
/// own date, or else the date the phone gave the file. The backup's own files are only read:
/// changing an exported copy never changes the backup. A copy already there from an earlier
/// export is kept; a same-named file that is not this photo gets " (2)", " (3)"... instead.
/// Err when the backup's files cannot be listed: that is not a backup without photos.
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
        .filter(|(p, ..)| {
            let ext = extension(p);
            MEDIA.contains(&ext.as_str())
                // Hidden folders hold thumbnails and app caches.
                && !p.strip_prefix(root).unwrap_or(p).iter().any(|c| c.to_string_lossy().starts_with('.'))
        })
        .collect();
    let mut done = Sorted {
        unread: listing.note(),
        ..Sorted::default()
    };
    let mut taken = HashSet::new();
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
        let month = EXIF
            .contains(&extension(path).as_str())
            .then(|| head(path).and_then(|h| exif_month(&h)))
            .flatten()
            .or_else(|| file_month(*mtime));
        let dir = match month {
            Some((y, m)) => to.join(y.to_string()).join(format!("{m:02}")),
            None => to.join("Unknown date"),
        };
        let time = (*mtime > 0).then(|| UNIX_EPOCH + Duration::from_secs(mtime.unsigned_abs()));
        let (target, there) =
            match target(&dir, path, *size, time, &mut taken, &|p| fs::metadata(p)) {
                Ok(found) => found,
                Err(e) => {
                    done.failed.push((path.clone(), e.to_string()));
                    continue;
                }
            };
        if !there {
            let copied = fs::create_dir_all(&dir).and_then(|()| copy_out(path, &target, time));
            if let Err(e) = copied {
                done.failed.push((path.clone(), e.to_string()));
                continue;
            }
        }
        done.sorted += 1;
    }
    Ok(done)
}

/// The lowercase extension of a file's own name (a sealed file's name without `.pbenc`).
fn extension(path: &Path) -> String {
    store::plain_path(path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Year and month of a file time in Unix seconds, in this computer's time zone. A missing
/// time (0 or before 1970) is not a date.
fn file_month(secs: i64) -> Option<(u16, u16)> {
    let ms = secs.checked_mul(1000).filter(|&ms| ms > 0)?;
    local(ms).map(|[y, m, ..]| (y, m))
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
    let mut n = 1;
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
        n += 1;
        let target = dir.join(&name);
        if !taken.insert(target.to_string_lossy().to_lowercase()) {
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
                taken.remove(&target.to_string_lossy().to_lowercase());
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
    if !store::is_sealed(src) {
        return crate::disk::same_file(src, existing);
    }
    let (Ok(from), Ok(there), Ok(key)) = (File::open(src), File::open(existing), key_for(src))
    else {
        return false;
    };
    let mut same = Same(BufReader::new(there), Vec::new());
    crypt::decrypt(&key, &mut BufReader::new(from), &mut same).is_ok()
        && same.0.read(&mut [0]).is_ok_and(|n| n == 0)
}

/// A writer that checks each byte written against the next byte of a file, and refuses the
/// first one that differs.
struct Same<R>(R, Vec<u8>);

impl<R: Read> Write for Same<R> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.1.resize(b.len(), 0);
        self.0.read_exact(&mut self.1)?;
        if self.1 != b {
            return Err(io::Error::other("not the same"));
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Copies a backup file, opened if sealed, to `dest` under a side name first, with the file
/// time `time`. A file is never linked to the backup's own copy.
fn copy_out(src: &Path, dest: &Path, time: Option<SystemTime>) -> io::Result<()> {
    let mut staged = Staged::new(dest)?;
    {
        let file = staged.file()?;
        let mut from = File::open(src)?;
        if store::is_sealed(src) {
            let mut w = BufWriter::new(file);
            crypt::decrypt(&key_for(src)?, &mut BufReader::new(from), &mut w)?;
            w.flush()?;
        } else {
            io::copy(&mut from, file)?;
        }
    }
    if let Some(time) = time {
        staged.file()?.set_modified(time)?;
    }
    staged.commit()
}

/// The key that opens a sealed file of a backup, when the backup was unlocked this session.
fn key_for(sealed: &Path) -> io::Result<crypt::Key> {
    store::root_of(sealed)
        .and_then(|root| password::key(&root))
        .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, LOCKED))
}

/// The first [`HEAD`] bytes of a backup file, opened if sealed.
fn head(path: &Path) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let file = File::open(path).ok()?;
    if store::is_sealed(path) {
        // Opening stops with an error once the head is full; what was opened is kept.
        let mut w = Head(&mut out);
        let _ = crypt::decrypt(&key_for(path).ok()?, &mut BufReader::new(file), &mut w);
    } else {
        file.take(HEAD).read_to_end(&mut out).ok()?;
    }
    Some(out)
}

/// A writer that keeps the first [`HEAD`] bytes and then refuses more.
struct Head<'a>(&'a mut Vec<u8>);

impl Write for Head<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let room = (HEAD as usize).saturating_sub(self.0.len());
        if room == 0 {
            return Err(io::Error::other("enough read"));
        }
        let n = room.min(b.len());
        self.0.extend_from_slice(&b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Year and month the photo was taken, from its Exif: DateTimeOriginal, else DateTime. Looks
/// for the Exif block of a JPG or HEIC, or reads a DNG or TIFF as one.
fn exif_month(bytes: &[u8]) -> Option<(u16, u16)> {
    let tiff = if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        bytes
    } else {
        let at = bytes.windows(6).position(|w| w == b"Exif\0\0")?;
        &bytes[at + 6..]
    };
    let le = match tiff.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |i: usize| {
        let b = [*tiff.get(i)?, *tiff.get(i + 1)?];
        Some(if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let u32_at = |i: usize| {
        let b = tiff.get(i..i.checked_add(4)?)?.try_into().ok()?;
        Some(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        } as usize)
    };
    // The value of `tag` in the folder (IFD) at `ifd`: its offset in `tiff`.
    let find = |ifd: usize, tag: u16| -> Option<usize> {
        let n = u16_at(ifd)? as usize;
        (0..n.min(512))
            .map(|k| ifd + 2 + 12 * k)
            .find(|&e| u16_at(e) == Some(tag))
            .map(|e| e + 8)
    };
    let text_at = |entry: Option<usize>| -> Option<(u16, u16)> {
        let at = u32_at(entry?)?;
        let text = std::str::from_utf8(tiff.get(at..at.checked_add(7)?)?).ok()?;
        let (year, month) = text.split_once(':')?;
        let year: u16 = year.parse().ok().filter(|y| (1..=9999).contains(y))?;
        let month: u16 = month.parse().ok().filter(|m| (1..=12).contains(m))?;
        Some((year, month))
    };
    let ifd0 = u32_at(4)?;
    let exif = find(ifd0, 0x8769).and_then(u32_at);
    text_at(exif.and_then(|e| find(e, 0x9003))).or_else(|| text_at(find(ifd0, 0x0132)))
}

/// `sort_photos` for tests in other modules.
#[cfg(test)]
pub(crate) fn sort_photos_for_test(root: &Path, to: &Path) {
    let done = sort_photos(root, to, &|_| {}, &|| false).unwrap();
    assert!(done.failed.is_empty(), "{:?}", done.failed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn never() -> bool {
        false
    }

    /// A little-endian TIFF with DateTimeOriginal `date` in its Exif folder.
    fn exif(date: &str) -> Vec<u8> {
        let mut t = b"II*\0\x08\0\0\0".to_vec();
        // IFD0 at 8: one entry, the Exif folder at 26.
        t.extend([1, 0, 0x69, 0x87, 4, 0, 1, 0, 0, 0, 26, 0, 0, 0, 0, 0, 0, 0]);
        // Exif folder at 26: one entry, DateTimeOriginal (ASCII, 20) at 44.
        t.extend([1, 0, 0x03, 0x90, 2, 0, 20, 0, 0, 0, 44, 0, 0, 0, 0, 0, 0, 0]);
        t.extend(date.as_bytes());
        t.push(0);
        t
    }

    fn jpg_with_exif(date: &str) -> Vec<u8> {
        let mut jpg = b"\xff\xd8\xff\xe1\0\0Exif\0\0".to_vec();
        jpg.extend(exif(date));
        jpg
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

    #[test]
    fn reads_the_date_a_photo_was_taken() {
        assert_eq!(exif_month(&exif("2019:05:01 10:00:00")), Some((2019, 5)));
        assert_eq!(
            exif_month(&jpg_with_exif("2001:12:31 23:59:59")),
            Some((2001, 12))
        );
        assert_eq!(exif_month(&exif("0000:00:00 00:00:00")), None);
        assert_eq!(exif_month(b"no exif here"), None);
        assert_eq!(exif_month(b"Exif\0\0II*\0\xff\xff\xff\xff"), None);
        // Cut short anywhere, it reads nothing rather than fail.
        let whole = exif("2019:05:01 10:00:00");
        for end in 0..whole.len() - 1 {
            let _ = exif_month(&whole[..end]);
        }
    }
}
