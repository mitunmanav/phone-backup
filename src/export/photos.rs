//! Sorting a backup's photos and videos into year and month folders.

use super::time::local;
use crate::backup::{FoldedMap, rel};
use crate::disk::Inside;
use crate::disk::{BackupRel, Staged, fold_case};
use crate::job::Msg;
use crate::store::StoredFile;
use crate::words::{count, files};
use crate::{restore, store};
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) const MEDIA: [&str; 14] = [
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "dng", "mp4", "mov", "3gp", "mkv", "webm",
    "avi",
];

/// Photos whose own date (Exif) is read: it stays right when the file's time was reset by a
/// copy or a move to a new phone.
const EXIF: [&str; 5] = ["jpg", "jpeg", "heic", "heif", "dng"];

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
        .filter_map(|f| {
            let ext = extension(&f.0);
            let exif = EXIF.contains(&ext.as_str());
            (MEDIA.contains(&ext.as_str())
                // Hidden folders hold thumbnails and app caches.
                && !f.0.strip_prefix(root).unwrap_or(&f.0).iter().any(|c| c.to_string_lossy().starts_with('.')))
            .then_some((f, exif))
        })
        .collect();
    let mut done = Sorted {
        unread: listing.note(),
        ..Sorted::default()
    };
    // Each plain photo is checked against its checksum as it is copied, so one damaged since the
    // backup is not exported as if it were whole. Sealed photos are checked by opening them.
    let sums = restore::backup_sums(root)?;
    let folded_sums = sums.as_ref().map(|s| FoldedMap::new(root, s));
    let mut taken = HashMap::new();
    // Every photo is read never through a link or junction, even one swapped in after the
    // listing.
    let inside = Inside::new(root);
    for (i, ((path, size, mtime), exif)) in media.iter().enumerate() {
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
        let month = exif
            .then(|| photo_month(&inside, path))
            .flatten()
            .or_else(|| file_month(*mtime));
        let dir = match month {
            Some((y, m)) => to.join(y.to_string()).join(format!("{m:02}")),
            None => to.join("Unknown date"),
        };
        let time = Some(*mtime)
            .filter(|&secs| secs > 0)
            .and_then(|secs| UNIX_EPOCH.checked_add(Duration::from_secs(secs.unsigned_abs())));
        let listed = folded_sums.as_ref().and_then(|s| {
            let key = BackupRel::new(&rel(root, path))?;
            s.get_unique_file(root, &key)
        });
        let want = store::own_listed_sum(path, listed.map(String::as_str));
        // A file that takes the name between the look and the copy, as a sync app can drop one
        // in, is left as it is: the photo goes under the next free name.
        let mut tries: u8 = 0;
        let copied = loop {
            tries = tries.saturating_add(1);
            let one = match crate::disk::no_link_below(root, &dir) {
                true => target(&dir, path, *size, time, &mut taken, &|p| {
                    fs::symlink_metadata(p)
                })
                .and_then(|(target, there)| match there {
                    true => Ok(()),
                    false => fs::create_dir_all(&dir)
                        .and_then(|()| copy_out(&inside, path, &target, time, want)),
                }),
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
/// there is never written over. `taken` maps each folded path to the next suffix to try when
/// that path is used as a base.
fn target(
    dir: &Path,
    path: &Path,
    size: u64,
    time: Option<SystemTime>,
    taken: &mut HashMap<String, usize>,
    look: &dyn Fn(&Path) -> io::Result<fs::Metadata>,
) -> io::Result<(PathBuf, bool)> {
    // A sealed photo is exported opened, under its own name.
    let plain = store::plain_path(path);
    let stem = plain.file_stem().unwrap_or_default().to_string_lossy();
    let ext = plain.extension().map(|e| e.to_string_lossy());
    let mut n: usize = 1;
    let mut base: Option<String> = None;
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
        let cur = n;
        n = n.saturating_add(1);
        let target = dir.join(&name);
        let key = fold_case(&target.to_string_lossy());
        let entry = match taken.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                if cur == 1 {
                    n = *entry.get();
                    base = Some(entry.key().clone());
                }
                continue;
            }
            std::collections::hash_map::Entry::Vacant(entry) => entry,
        };
        let done = match look(&target) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((target, false)),
            Err(e) => Err(io::Error::new(
                e.kind(),
                format!("cannot check {}: {e}", target.display()),
            )),
            Ok(m)
                if m.is_file()
                    && m.len() == size
                    && same_time(m.modified().ok(), time)
                    && !same_file_id(path, &target)
                    && same_photo(path, &target) =>
            {
                Ok((target, true))
            }
            // Someone else's file, or an older version of this photo: left as it is.
            Ok(_) => {
                // Keep this gap for later photos to try again.
                base = None;
                continue;
            }
        };
        entry.insert(2);
        if let Some(base) = base {
            taken.insert(base, n);
        }
        return done;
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

/// True when `a` and `b` are the same file, as two hard links to one file.
fn same_file_id(a: &Path, b: &Path) -> bool {
    match (crate::disk::file_id(a), crate::disk::file_id(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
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

/// The most of a HEIC's Exif item that is read: far more than a date needs.
const EXIF_ITEM_MAX: u64 = 1 << 20;

/// Year and month a photo was taken, from its Exif. A HEIC can keep its Exif anywhere in the
/// file, so when its first bytes do not hold it, it is read from where the file says it is.
fn photo_month(inside: &Inside, path: &Path) -> Option<(u16, u16)> {
    let head = store::read_part(inside, path, 0, HEAD)?;
    exif_month(&head).or_else(|| {
        let (at, len) = heif_exif_at(&head)?;
        exif_month(heif_tiff(&store::read_part(
            inside,
            path,
            at,
            len.min(EXIF_ITEM_MAX),
        )?))
    })
}

/// The boxes of an ISO media file (HEIC, MP4) in `b`: each one's type and contents. A box cut
/// off at the end of `b` ends the list.
fn boxes(b: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut rest = b;
    while let Some(&[s0, s1, s2, s3, k0, k1, k2, k3]) = rest.first_chunk::<8>() {
        // A size too big for this computer is a box cut off, so it ends the list.
        let fits = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
        let (size, start) = match u32::from_be_bytes([s0, s1, s2, s3]) {
            0 => (rest.len(), 8),
            1 => match rest.get(8..).and_then(<[u8]>::first_chunk::<8>) {
                Some(l) => (fits(u64::from_be_bytes(*l)), 16),
                None => break,
            },
            n => (fits(u64::from(n)), 8),
        };
        let Some((whole, after)) = rest.split_at_checked(size) else {
            break;
        };
        let Some(body) = whole.get(start..) else {
            break;
        };
        out.push(([k0, k1, k2, k3], body));
        rest = after;
    }
    out
}

/// A big-endian number of `n` bytes (0, 2, 4 or 8) from `b` at `*at`, moving `*at` past it.
fn number(b: &[u8], at: &mut usize, n: usize) -> Option<u64> {
    let end = at.checked_add(n)?;
    let bytes = b.get(*at..end)?;
    *at = end;
    Some(bytes.iter().fold(0, |v, &x| (v << 8) | u64::from(x)))
}

/// Where a HEIC file keeps its Exif item, from its `meta` box in `head`: the item's place in
/// the file and its length.
fn heif_exif_at(head: &[u8]) -> Option<(u64, u64)> {
    let top = boxes(head);
    let meta = top.iter().find(|(k, _)| k == b"meta")?.1.get(4..)?;
    let inside = boxes(meta);
    let find = |kind: &[u8; 4]| inside.iter().find(|(k, _)| k == kind).map(|(_, b)| *b);

    // The item list: which item is the Exif one.
    let iinf = find(b"iinf")?;
    // An empty box has no version byte, and is no list.
    let version = *iinf.first()?;
    let mut at = 4;
    number(iinf, &mut at, if version == 0 { 2 } else { 4 })?;
    let id = boxes(iinf.get(at..)?).into_iter().find_map(|(k, infe)| {
        let v = *infe.first()?;
        if k != *b"infe" || v < 2 {
            return None;
        }
        let mut at = 4;
        let id = number(infe, &mut at, if v == 2 { 2 } else { 4 })?;
        at = at.checked_add(2)?;
        (infe.get(at..at.checked_add(4)?)? == b"Exif").then_some(id)
    })?;

    // The item locations: where that item's bytes are.
    let iloc = find(b"iloc")?;
    let v = *iloc.first()?;
    let mut at = 4;
    let sizes = usize::try_from(number(iloc, &mut at, 2)?).ok()?;
    let (off_size, len_size) = (sizes >> 12, (sizes >> 8) & 15);
    let (base_size, index_size) = ((sizes >> 4) & 15, if v == 0 { 0 } else { sizes & 15 });
    // HEIF allows field sizes 0, 4 and 8 only. A length of 0 bytes would let each extent read
    // nothing, and a damaged file spin through millions of them.
    let allowed = |n: usize| matches!(n, 0 | 4 | 8);
    if ![off_size, len_size, base_size, index_size]
        .into_iter()
        .all(allowed)
        || len_size == 0
    {
        return None;
    }
    let items = number(iloc, &mut at, if v < 2 { 2 } else { 4 })?;
    for _ in 0..items {
        let item = number(iloc, &mut at, if v < 2 { 2 } else { 4 })?;
        let method = if v == 0 {
            0
        } else {
            number(iloc, &mut at, 2)? & 15
        };
        number(iloc, &mut at, 2)?;
        let base = number(iloc, &mut at, base_size)?;
        let extents = number(iloc, &mut at, 2)?;
        let mut first = None;
        for _ in 0..extents {
            number(iloc, &mut at, index_size)?;
            let off = number(iloc, &mut at, off_size)?;
            let len = number(iloc, &mut at, len_size)?;
            first.get_or_insert((base.checked_add(off)?, len));
        }
        // Only an item kept in the file itself is read; method 0 says so.
        if item == id {
            return first.filter(|_| method == 0);
        }
    }
    None
}

/// A HEIC Exif item without what HEIF puts before its TIFF data: the 4-byte offset to it, and
/// "Exif\0\0".
fn heif_tiff(item: &[u8]) -> &[u8] {
    let skip = item.first_chunk::<4>().map_or(0, |n| {
        usize::try_from(u32::from_be_bytes(*n)).unwrap_or(usize::MAX)
    });
    let tiff = skip
        .checked_add(4)
        .and_then(|from| item.get(from..))
        .unwrap_or_default();
    tiff.strip_prefix(b"Exif\0\0").unwrap_or(tiff)
}

/// Year and month the photo was taken, from its Exif: DateTimeOriginal, else DateTime. Looks
/// for the Exif block of a JPG or HEIC, or reads a DNG or TIFF as one.
fn exif_month(bytes: &[u8]) -> Option<(u16, u16)> {
    let tiff = if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        bytes
    } else {
        let at = bytes.windows(6).position(|w| w == b"Exif\0\0")?;
        bytes.get(at.checked_add(6)?..)?
    };
    let le = match tiff.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |i: usize| {
        let b = [*tiff.get(i)?, *tiff.get(i.checked_add(1)?)?];
        Some(if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let u32_at = |i: usize| {
        let b = tiff.get(i..i.checked_add(4)?)?.try_into().ok()?;
        let n = if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        };
        usize::try_from(n).ok()
    };
    // The value of `tag` in the folder (IFD) at `ifd`: its offset in `tiff`.
    let find = |ifd: usize, tag: u16| -> Option<usize> {
        let n = usize::from(u16_at(ifd)?);
        (0..n.min(512))
            .map_while(|k| k.checked_mul(12)?.checked_add(2)?.checked_add(ifd))
            .find(|&e| u16_at(e) == Some(tag))?
            .checked_add(8)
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

/// For the fuzz targets in fuzz/: reads any bytes as the start of a photo, as sorting photos by
/// month does: its Exif date, and for a HEIC the Exif item where the file says it is.
#[cfg(feature = "fuzzing")]
pub fn fuzz_heif(head: &[u8]) {
    let _ = exif_month(head);
    if let Some((at, len)) = heif_exif_at(head) {
        let start = usize::try_from(at).unwrap_or(usize::MAX);
        let len = usize::try_from(len.min(EXIF_ITEM_MAX)).unwrap_or(usize::MAX);
        let item = head.get(start..).unwrap_or_default();
        let _ = exif_month(heif_tiff(item.get(..len).unwrap_or(item)));
    }
}

#[cfg(test)]
mod tests {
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

        assert!(photo_month(&inside, &photo).is_none());
        assert!(copy_out(&inside, &photo, &to.path().join("a.jpg"), None, None).is_err());
        assert!(!to.path().join("a.jpg").exists());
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

    /// An ISO media box of `kind` holding `body`.
    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend(kind);
        b.extend(body);
        b
    }

    #[test]
    fn a_box_bigger_than_the_file_ends_the_list() {
        let mut b = mp4_box(b"ftyp", b"heic");
        // A 64-bit size near the largest number, then a few bytes.
        b.extend([0, 0, 0, 1]);
        b.extend(b"mdat");
        b.extend(u64::MAX.to_be_bytes());
        b.extend([1, 2, 3]);
        let found = boxes(&b);
        assert_eq!(found.len(), 1);
        assert_eq!(found.first().map(|f| f.0), Some(*b"ftyp"));
        // A box whose size is smaller than its own header ends it too.
        assert!(boxes(&[0, 0, 0, 4, b'f', b'r', b'e', b'e']).is_empty());
    }

    /// A HEIC file whose Exif item, dated `date`, comes after `gap` bytes of picture: its
    /// `meta` box lists the item and where it is, as a phone writes it.
    fn heic_with_exif_after(gap: usize, date: &str) -> Vec<u8> {
        let mut item = vec![0, 0, 0, 6];
        item.extend(b"Exif\0\0");
        item.extend(exif(date));
        // infe version 2: item 1 of type Exif.
        let infe = mp4_box(
            b"infe",
            &[2, 0, 0, 0, 0, 1, 0, 0, b'E', b'x', b'i', b'f', 0],
        );
        let mut iinf_body = vec![0, 0, 0, 0, 0, 1];
        iinf_body.extend(&infe);
        let iinf = mp4_box(b"iinf", &iinf_body);
        let ftyp = mp4_box(b"ftyp", b"heicmif1heic");
        let iloc_len = 8 + 4 + 2 + 2 + 2 + 2 + 2 + 4 + 4;
        let meta_len = 8 + 4 + iinf.len() + iloc_len;
        let at = (ftyp.len() + meta_len + 8 + gap) as u32;
        // iloc version 0: offsets and lengths of 4 bytes, no base offset; one item, one extent.
        let mut iloc_body = vec![0, 0, 0, 0, 0x44, 0x00, 0, 1, 0, 1, 0, 0, 0, 1];
        iloc_body.extend(at.to_be_bytes());
        iloc_body.extend((item.len() as u32).to_be_bytes());
        let mut meta_body = vec![0, 0, 0, 0];
        meta_body.extend(iinf);
        meta_body.extend(mp4_box(b"iloc", &iloc_body));
        let mut mdat = vec![0x55; gap];
        mdat.extend(&item);
        let mut file = ftyp;
        file.extend(mp4_box(b"meta", &meta_body));
        file.extend(mp4_box(b"mdat", &mdat));
        assert_eq!(&file[at as usize..at as usize + 4], [0, 0, 0, 6]);
        file
    }

    /// The `meta` box of a HEIC file holding `inside`, the boxes a phone puts there.
    fn heic_meta(inside: &[Vec<u8>]) -> Vec<u8> {
        let mut meta_body = vec![0, 0, 0, 0];
        for b in inside {
            meta_body.extend(b);
        }
        let mut file = mp4_box(b"ftyp", b"heicmif1heic");
        file.extend(mp4_box(b"meta", &meta_body));
        file
    }

    #[test]
    fn a_heic_with_an_empty_item_list_has_no_date_and_no_crash() {
        let file = heic_meta(&[mp4_box(b"iinf", &[])]);

        assert_eq!(heif_exif_at(&file), None);
    }

    #[test]
    fn a_heic_whose_item_places_take_no_bytes_is_refused_at_once() {
        // Item 1 is the Exif one; iloc gives every field 0 bytes and 65,535 items, each with
        // 65,535 extents that would read nothing.
        let infe = mp4_box(
            b"infe",
            &[2, 0, 0, 0, 0, 1, 0, 0, b'E', b'x', b'i', b'f', 0],
        );
        let mut iinf_body = vec![0, 0, 0, 0, 0, 1];
        iinf_body.extend(&infe);
        let mut iloc_body = vec![1, 0, 0, 0, 0x00, 0x00, 0xff, 0xff];
        for _ in 0..1000 {
            iloc_body.extend([0, 2, 0, 0, 0, 0, 0xff, 0xff]);
        }
        let file = heic_meta(&[mp4_box(b"iinf", &iinf_body), mp4_box(b"iloc", &iloc_body)]);

        assert_eq!(heif_exif_at(&file), None);
    }

    #[test]
    fn a_heic_field_size_heif_does_not_allow_is_refused() {
        let mut file = heic_with_exif_after(0, "2021:06:01 10:00:00");
        // The iloc sizes byte, 0x44 (4-byte offsets and lengths), made 0x94: 9-byte offsets.
        let at = file.windows(4).position(|w| w == b"iloc").unwrap() + 8;
        assert_eq!(file[at], 0x44);
        file[at] = 0x94;

        assert_eq!(heif_exif_at(&file), None);
    }

    #[test]
    fn a_heic_date_kept_past_the_first_bytes_is_found_where_the_file_says() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let heic = heic_with_exif_after(200_000, "2018:07:09 10:00:00");
        let plain = root.join("files/DCIM/far.heic");
        fs::create_dir_all(plain.parent().unwrap()).unwrap();
        fs::write(&plain, &heic).unwrap();
        assert_eq!(exif_month(&heic[..HEAD as usize]), None);

        let inside = crate::disk::Inside::new(root);
        assert_eq!(photo_month(&inside, &plain), Some((2018, 7)));

        // A sealed one is opened only as far as the Exif item.
        password::set_password(root, "pw", password::Scope::All).unwrap();
        let sealed = store::write_file(root, &root.join("files/DCIM/sealed.heic"), &heic).unwrap();
        assert_eq!(photo_month(&inside, &sealed), Some((2018, 7)));
        password::forget(root);

        // A file whose boxes say nothing sensible has no date.
        assert_eq!(heif_exif_at(b"\0\0\0\x01meta"), None);
        assert_eq!(heif_exif_at(&heic[..40]), None);
    }

    fn set_time(path: &Path, secs: u64) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }

    /// A backup with one January 2026 photo in `files/DCIM`, and its photos export folder.
    fn one_photo() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let camera = root.path().join("files/DCIM");
        fs::create_dir_all(&camera).unwrap();
        fs::write(camera.join("a.jpg"), "one").unwrap();
        set_time(&camera.join("a.jpg"), 1_768_478_400);
        let to = root.path().join("exports/photos");
        (root, to)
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
    fn both_photos_saved_for_one_phone_path_are_exported() {
        let root = tempfile::tempdir().unwrap();
        let one = root.path().join("files/DCIM/a_b.jpg");
        let two = root.path().join("files/DCIM/a_b (2).jpg");
        for (path, bytes, secs) in [(&one, "one", 1_768_478_400), (&two, "two!", 1_768_478_460)] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
            set_time(path, secs);
        }
        fs::write(
            root.path().join(crate::backup::RENAMED),
            "files/DCIM/a_b.jpg\t/sdcard/DCIM/a:b.jpg\nfiles/DCIM/a_b (2).jpg\t/sdcard/DCIM/a:b.jpg\n",
        )
        .unwrap();
        crate::backup::update_sums(root.path(), &[], &[one, two], &|_| {}).unwrap();
        let to = root.path().join("exports/photos");

        let done = sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        assert_eq!(done.sorted, 2, "{:?}", done.failed);
        assert_eq!(names_in(&to.join("2026/01")), ["a_b (2).jpg", "a_b.jpg"]);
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

    /// Calls `target` for a one-byte photo with no time.
    fn take<P: AsRef<Path>>(
        dir: &Path,
        source: P,
        taken: &mut HashMap<String, usize>,
        look: &dyn Fn(&Path) -> io::Result<fs::Metadata>,
    ) -> io::Result<(PathBuf, bool)> {
        target(dir, source.as_ref(), 1, None, taken, look)
    }

    #[test]
    fn a_name_that_cannot_be_checked_is_not_taken_as_free() {
        let dir = tempfile::tempdir().unwrap();
        let denied = |_: &Path| -> io::Result<fs::Metadata> {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        };

        let found = take(dir.path(), "a.jpg", &mut HashMap::new(), &denied);

        let e = found.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        assert!(e.to_string().contains("a.jpg"), "{e}");
    }

    #[test]
    fn a_file_on_disk_that_is_not_this_photo_is_retried_for_each_photo() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other");
        fs::write(&other, "not this photo").unwrap();
        let mut taken = HashMap::new();
        let looks = std::cell::RefCell::new(Vec::new());
        let look = |p: &Path| -> io::Result<fs::Metadata> {
            looks
                .borrow_mut()
                .push(p.file_name().unwrap().to_string_lossy().into_owned());
            if p.ends_with("a.jpg") {
                fs::metadata(&other)
            } else {
                Err(io::Error::from(io::ErrorKind::NotFound))
            }
        };

        let first = take(dir.path(), "files/DCIM/a.jpg", &mut taken, &look).unwrap();
        let second = take(dir.path(), "files/DCIM/a.jpg", &mut taken, &look).unwrap();

        assert_eq!(first, (dir.path().join("a (2).jpg"), false));
        assert_eq!(second, (dir.path().join("a (3).jpg"), false));
        assert_eq!(
            *looks.borrow(),
            ["a.jpg", "a (2).jpg", "a.jpg", "a (3).jpg"]
        );
    }

    #[test]
    fn a_natural_suffix_name_taken_by_another_photo_is_not_reused() {
        let dir = tempfile::tempdir().unwrap();
        let mut taken = HashMap::new();
        let free = |_: &Path| Err(io::Error::from(io::ErrorKind::NotFound));

        let one = take(dir.path(), "files/DCIM/a.jpg", &mut taken, &free).unwrap();
        let two = take(dir.path(), "files/DCIM/a (2).jpg", &mut taken, &free).unwrap();
        let again = take(dir.path(), "files/DCIM/a.jpg", &mut taken, &free).unwrap();

        assert_eq!(one, (dir.path().join("a.jpg"), false));
        assert_eq!(two, (dir.path().join("a (2).jpg"), false));
        assert_eq!(again, (dir.path().join("a (3).jpg"), false));
    }

    #[test]
    fn names_that_differ_only_in_case_keep_their_own_letters() {
        let dir = tempfile::tempdir().unwrap();
        let mut taken = HashMap::new();
        let free = |_: &Path| Err(io::Error::from(io::ErrorKind::NotFound));

        let first = take(dir.path(), "A.JPG", &mut taken, &free).unwrap();
        let second = take(dir.path(), "a.jpg", &mut taken, &free).unwrap();

        assert_eq!(first, (dir.path().join("A.JPG"), false));
        assert_eq!(second, (dir.path().join("a (2).jpg"), false));
    }

    #[test]
    fn a_name_whose_check_failed_stays_taken_for_later_photos() {
        let dir = tempfile::tempdir().unwrap();
        let mut taken = HashMap::new();
        let look = |p: &Path| -> io::Result<fs::Metadata> {
            if p.ends_with("a.jpg") {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                Err(io::Error::from(io::ErrorKind::NotFound))
            }
        };

        let first = take(dir.path(), "a.jpg", &mut taken, &look);
        let second = take(dir.path(), "a.jpg", &mut taken, &look).unwrap();

        assert_eq!(first.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(second, (dir.path().join("a (2).jpg"), false));
    }

    #[test]
    fn a_name_already_holding_the_same_photo_stays_taken_for_later_photos() {
        let dir = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.jpg"), "a").unwrap();
        fs::write(src.path().join("a.jpg"), "a").unwrap();
        let mut taken = HashMap::new();
        let look = |p: &Path| fs::symlink_metadata(p);
        let source = src.path().join("a.jpg");

        let first = take(dir.path(), &source, &mut taken, &look).unwrap();
        fs::write(&source, "b").unwrap();
        let second = take(dir.path(), &source, &mut taken, &look).unwrap();

        assert_eq!(first, (dir.path().join("a.jpg"), true));
        assert_eq!(second, (dir.path().join("a (2).jpg"), false));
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
        let (root, to) = one_photo();
        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        let again = sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        assert_eq!(again.sorted, 1);
        assert_eq!(names_in(&to.join("2026/01")), ["a.jpg"]);
    }

    #[test]
    fn a_different_photo_with_the_same_name_size_and_time_is_still_exported() {
        let (root, to) = one_photo();
        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();
        // Another photo, same size and time: only its bytes tell it apart.
        let camera = root.path().join("files/DCIM");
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
        let (root, to) = one_photo();
        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        let mut exported = fs::File::options()
            .append(true)
            .open(to.join("2026/01/a.jpg"))
            .unwrap();
        exported.write_all(b" edited").unwrap();

        assert_eq!(
            fs::read_to_string(root.path().join("files/DCIM/a.jpg")).unwrap(),
            "one"
        );
    }

    #[test]
    fn an_export_that_is_a_hard_link_to_the_backup_is_not_taken_as_exported() {
        let root = tempfile::tempdir().unwrap();
        let back = root.path().join("files/DCIM/a.jpg");
        fs::create_dir_all(back.parent().unwrap()).unwrap();
        fs::write(&back, "one").unwrap();
        set_time(&back, 1_768_478_400);
        let to = root.path().join("exports/photos");
        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();
        let month = to.join("2026/01");
        fs::remove_file(month.join("a.jpg")).unwrap();
        fs::hard_link(&back, month.join("a.jpg")).unwrap();

        let again = sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        assert!(again.failed.is_empty(), "{:?}", again.failed);
        assert_eq!(names_in(&month), ["a (2).jpg", "a.jpg"]);
        let copy = month.join("a (2).jpg");
        assert_ne!(
            crate::disk::file_id(&copy).ok(),
            crate::disk::file_id(&back).ok()
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_export_that_is_a_link_to_the_backup_is_not_taken_as_exported() {
        let root = tempfile::tempdir().unwrap();
        let back = root.path().join("files/DCIM/a.jpg");
        fs::create_dir_all(back.parent().unwrap()).unwrap();
        fs::write(&back, "one").unwrap();
        set_time(&back, 1_768_478_400);
        let to = root.path().join("exports/photos");
        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();
        let month = to.join("2026/01");
        fs::remove_file(month.join("a.jpg")).unwrap();
        std::os::unix::fs::symlink(&back, month.join("a.jpg")).unwrap();

        let again = sort_photos(root.path(), &to, &|_| {}, &never).unwrap();

        assert!(again.failed.is_empty(), "{:?}", again.failed);
        assert_eq!(names_in(&month), ["a (2).jpg", "a.jpg"]);
        assert!(
            fs::symlink_metadata(month.join("a.jpg"))
                .unwrap()
                .is_symlink()
        );
        assert!(
            !fs::symlink_metadata(month.join("a (2).jpg"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn a_photo_changed_in_the_backup_is_exported_again() {
        let (root, to) = one_photo();
        sort_photos(root.path(), &to, &|_| {}, &never).unwrap();
        let camera = root.path().join("files/DCIM");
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

    /// Timing runs: `cargo speed`.
    mod speed {
        use super::*;
        use std::cell::Cell;
        use std::time::Instant;

        fn timed(dir: &Path, sources: &[String]) -> (Duration, usize) {
            let mut taken = HashMap::new();
            let looks = Cell::new(0);
            let look = |_: &Path| -> io::Result<fs::Metadata> {
                looks.set(looks.get() + 1);
                Err(io::Error::from(io::ErrorKind::NotFound))
            };
            let started = Instant::now();
            for name in sources {
                target(dir, Path::new(name), 3, None, &mut taken, &look).unwrap();
            }
            (started.elapsed(), looks.get())
        }

        /// 50,000 photos with 500 basenames repeated across 100 folders in one month, against
        /// the same number of calls with a different basename each time.
        #[test]
        #[ignore = "timing run"]
        fn repeated_names_in_one_month() {
            let dir = tempfile::tempdir().unwrap();
            let month = dir.path().join("2026/01");
            fs::create_dir_all(&month).unwrap();
            let repeated: Vec<String> = (0..100)
                .flat_map(|folder| {
                    (0..500).map(move |name| format!("files/DCIM/{folder}/IMG_{name:03}.jpg"))
                })
                .collect();
            let unique: Vec<String> = (0..50_000)
                .map(|name| format!("files/DCIM/IMG_{name:05}.jpg"))
                .collect();

            let (repeated_time, repeated_looks) = timed(&month, &repeated);
            let (unique_time, unique_looks) = timed(&month, &unique);

            assert_eq!(repeated.len(), 50_000);
            assert_eq!(repeated_looks, 50_000);
            assert_eq!(unique_looks, 50_000);
            println!(
                "photos: 50,000 repeated names in {repeated_time:?}; unique control in {unique_time:?}"
            );
        }
    }
}
