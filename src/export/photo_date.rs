//! When a photo or video was taken: the one rule the export and the gallery both follow.

use super::time::local;
use crate::disk::Inside;
use crate::store;
use std::path::Path;

/// Photos whose own date (Exif) is read: it stays right when the file's time was reset by a
/// copy or a move to a new phone.
const EXIF: [&str; 6] = ["jpg", "jpeg", "heic", "heif", "dng", "tif"];

/// How much of a photo is read for its date; a JPG keeps its Exif within its first 64 KB.
const HEAD: u64 = 65_536;

/// The day and minute a photo or video was taken, by the clock of the place it was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Taken {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    /// Minutes since midnight.
    pub minute: u16,
}

impl Taken {
    /// A real day of the calendar; None for one that is not, such as the 0000:00:00 a camera
    /// without a clock writes.
    pub(crate) fn new([year, month, day]: [u16; 3], minute: u16) -> Option<Taken> {
        let whole = chrono::NaiveDate::from_ymd_opt(year.into(), month.into(), day.into());
        whole.filter(|_| year > 0 && minute < 24 * 60)?;
        Some(Taken {
            year,
            month,
            day,
            minute,
        })
    }

    /// As Exif writes a date.
    pub(crate) fn exif_words(&self) -> String {
        format!(
            "{:04}:{:02}:{:02} {:02}:{:02}:00",
            self.year,
            self.month,
            self.day,
            self.minute / 60,
            self.minute % 60
        )
    }
}

/// Minutes since midnight at `hour`:`minute`; None when that is no time of day.
fn minute_of(hour: u16, minute: u16) -> Option<u16> {
    (hour < 24 && minute < 60).then(|| hour.saturating_mul(60).saturating_add(minute))
}

/// When the photo or video at `path` was taken, as it says itself: its Exif, or else the date in
/// its name, which cameras, WhatsApp and screenshots write there. None when it says neither;
/// the file's own time is then the best guess ([`file_date`]), as a copy or a move to a new phone
/// can reset it.
pub(crate) fn own_date(inside: &Inside, path: &Path) -> Option<Taken> {
    EXIF.contains(&extension(path).as_str())
        .then(|| exif_date_of(inside, path))
        .flatten()
        .or_else(|| name_date(&store::plain_path(path).file_name()?.to_string_lossy()))
}

/// The day of a file time in Unix seconds, in this computer's time zone. A missing time (0 or
/// before 1970) is not a date.
pub(crate) fn file_date(secs: i64) -> Option<Taken> {
    let ms = secs.checked_mul(1000).filter(|&ms| ms > 0)?;
    let [year, month, day, hour, minute, ..] = local(ms)?;
    Taken::new([year, month, day], minute_of(hour, minute)?)
}

/// The lowercase extension of a file's own name (a sealed file's name without `.pbenc`).
pub(crate) fn extension(path: &Path) -> String {
    store::plain_path(path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// The date in a file's name, such as `IMG_20240817_153012.jpg`, `PXL_20240817_...`,
/// `IMG-20240817-WA0004.jpg`, `VID_...`, `Screenshot_2024-08-17-15-30-12.png` or
/// `2024-08-17 15.30.12.jpg`. Digits that make no day since 1990 are not a date, nor are eight
/// digits inside a longer number.
pub(crate) fn name_date(name: &str) -> Option<Taken> {
    // Each run of digits, and what stands between it and the one before.
    let mut runs: Vec<(&str, &str)> = Vec::new();
    let mut rest = name;
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        let (gap, tail) = rest.split_at(at);
        let end = tail
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(tail.len());
        let (digits, after) = tail.split_at(end);
        runs.push((gap, digits));
        rest = after;
    }
    let number = |s: &str| s.parse::<u16>().ok();
    let joins = |gap: &str| matches!(gap, "-" | "_" | "." | " ");
    runs.iter().enumerate().find_map(|(i, (_, first))| {
        let next = |n: usize| runs.get(i.checked_add(n)?).filter(|(gap, _)| joins(gap));
        let (day, used) = match first.len() {
            8 => (
                [
                    number(first.get(..4)?)?,
                    number(first.get(4..6)?)?,
                    number(first.get(6..)?)?,
                ],
                1,
            ),
            4 => {
                let (month, day) = (next(1)?.1, next(2)?.1);
                if month.len() != 2 || day.len() != 2 {
                    return None;
                }
                ([number(first)?, number(month)?, number(day)?], 3)
            }
            _ => return None,
        };
        // The time after it: 153012 (Pixel adds thousandths), or 15-30-12.
        let minute = next(used).and_then(|(_, time)| match time.len() {
            6 | 9 => minute_of(number(time.get(..2)?)?, number(time.get(2..4)?)?),
            2 => minute_of(number(time)?, number(next(used.checked_add(1)?)?.1)?),
            _ => None,
        });
        Taken::new(day, minute.unwrap_or(0)).filter(|t| (1990..2100).contains(&t.year))
    })
}

/// The most of a HEIC's Exif item that is read: far more than a date needs.
const EXIF_ITEM_MAX: u64 = 1 << 20;

/// When a photo was taken, from its Exif. A HEIC can keep its Exif anywhere in the
/// file, so when its first bytes do not hold it, it is read from where the file says it is.
fn exif_date_of(inside: &Inside, path: &Path) -> Option<Taken> {
    let head = store::read_part(inside, path, 0, HEAD)?;
    exif_date(&head).or_else(|| {
        let (at, len) = heif_exif_at(&head)?;
        exif_date(heif_tiff(&store::read_part(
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
        let Some(body) = (size >= start).then(|| rest.get(start..size)).flatten() else {
            break;
        };
        out.push(([k0, k1, k2, k3], body));
        rest = rest.get(size..).unwrap_or_default();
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

/// When the photo was taken, from its Exif: DateTimeOriginal, else DateTime. Looks
/// for the Exif block of a JPG or HEIC, or reads a DNG or TIFF as one.
fn exif_date(bytes: &[u8]) -> Option<Taken> {
    exif_dated(bytes).map(|(taken, _)| taken)
}

/// When the photo was taken as its Exif writes it, "2024:08:17 15:30:12", to go in a copy of it.
pub(crate) fn exif_words(bytes: &[u8]) -> Option<String> {
    let (taken, words) = exif_dated(bytes)?;
    Some(words.unwrap_or_else(|| taken.exif_words()))
}

/// [`exif_date`], with the date as written when it is whole.
fn exif_dated(bytes: &[u8]) -> Option<(Taken, Option<String>)> {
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
    let text_at = |entry: Option<usize>| -> Option<(Taken, Option<String>)> {
        let at = u32_at(entry?)?;
        // "2024:08:17 15:30:12"; a camera may leave the time blank.
        let text = std::str::from_utf8(tiff.get(at..at.checked_add(10)?)?).ok()?;
        let mut parts = text.split(':').map(|p| p.trim().parse().ok());
        let day = [parts.next()??, parts.next()??, parts.next()??];
        let time = tiff.get(at.checked_add(10)?..at.checked_add(16)?);
        let minute = time
            .and_then(|t| std::str::from_utf8(t).ok()?.trim().split_once(':'))
            .and_then(|(h, m)| minute_of(h.parse().ok()?, m.parse().ok()?));
        let whole = tiff
            .get(at..at.checked_add(19)?)
            .and_then(|t| std::str::from_utf8(t).ok())
            .filter(|t| {
                let shape = "0000:00:00 00:00:00".chars();
                t.chars().zip(shape).all(|(c, like)| match like {
                    '0' => c.is_ascii_digit(),
                    like => c == like,
                })
            });
        let taken = Taken::new(day, minute.unwrap_or(0))?;
        Some((taken, whole.map(str::to_string)))
    };
    let ifd0 = u32_at(4)?;
    let exif = find(ifd0, 0x8769).and_then(u32_at);
    text_at(exif.and_then(|e| find(e, 0x9003))).or_else(|| text_at(find(ifd0, 0x0132)))
}

/// For the fuzz targets in fuzz/: reads any bytes as the start of a photo, as sorting photos by
/// month does: its Exif date, and for a HEIC the Exif item where the file says it is.
#[cfg(feature = "fuzzing")]
pub fn fuzz_heif(head: &[u8]) {
    let _ = exif_date(head);
    if let Some((at, len)) = heif_exif_at(head) {
        let start = usize::try_from(at).unwrap_or(usize::MAX);
        let len = usize::try_from(len.min(EXIF_ITEM_MAX)).unwrap_or(usize::MAX);
        let item = head.get(start..).unwrap_or_default();
        let _ = exif_date(heif_tiff(item.get(..len).unwrap_or(item)));
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::password;
    use std::fs;

    fn day(year: u16, month: u16, day: u16, minute: u16) -> Option<Taken> {
        Some(Taken {
            year,
            month,
            day,
            minute,
        })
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

    pub(in crate::export) fn jpg_with_exif(date: &str) -> Vec<u8> {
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
        assert_eq!(exif_date(&heic[..HEAD as usize]), None);

        let inside = crate::disk::Inside::new(root);
        assert_eq!(own_date(&inside, &plain), day(2018, 7, 9, 600));

        // A sealed one is opened only as far as the Exif item.
        password::set_password(root, "pw", password::Scope::All).unwrap();
        let sealed = store::write_file(root, &root.join("files/DCIM/sealed.heic"), &heic).unwrap();
        assert_eq!(own_date(&inside, &sealed), day(2018, 7, 9, 600));
        password::forget(root);

        // A file whose boxes say nothing sensible has no date.
        assert_eq!(heif_exif_at(b"\0\0\0\x01meta"), None);
        assert_eq!(heif_exif_at(&heic[..40]), None);
    }

    #[test]
    fn reads_the_date_a_photo_was_taken() {
        assert_eq!(
            exif_date(&exif("2019:05:01 10:00:00")),
            day(2019, 5, 1, 600)
        );
        assert_eq!(
            exif_date(&jpg_with_exif("2001:12:31 23:59:59")),
            day(2001, 12, 31, 1439)
        );
        assert_eq!(exif_date(&exif("0000:00:00 00:00:00")), None);
        assert_eq!(exif_date(b"no exif here"), None);
        assert_eq!(exif_date(b"Exif\0\0II*\0\xff\xff\xff\xff"), None);
        // Cut short anywhere, it reads nothing rather than fail.
        let whole = exif("2019:05:01 10:00:00");
        for end in 0..whole.len() - 1 {
            let _ = exif_date(&whole[..end]);
        }
    }

    #[test]
    fn a_date_in_the_name_is_read_as_cameras_and_apps_write_it() {
        for (name, minute) in [
            ("IMG_20240817_153012.jpg", 930),
            ("PXL_20240817_153012345.MP.jpg", 930),
            ("VID_20240817_153012.mp4", 930),
            ("20240817_153012.heic", 930),
            ("IMG-20240817-WA0004.jpg", 0),
            ("VID-20240817-WA0004.mp4", 0),
            ("Screenshot_20240817-153012_Maps.png", 930),
            ("Screenshot_2024-08-17-15-30-12-345_com.app.jpg", 930),
            ("2024-08-17.png", 0),
            ("2024-08-17 15.30.12.jpg", 930),
            ("signal-2024-08-17-153012.jpeg", 930),
        ] {
            assert_eq!(name_date(name), day(2024, 8, 17, minute), "{name}");
        }
    }

    #[test]
    fn a_number_that_is_no_date_is_not_read_as_one() {
        for name in [
            "DSC_0042.jpg",
            "FB_IMG_1692283812345.jpg",
            "12345678.jpg",
            "20241399.jpg",
            "20230229.jpg",
            "120240817.jpg",
            "2024-8-17.jpg",
            "photo.jpg",
            "",
        ] {
            assert_eq!(name_date(name), None, "{name}");
        }
    }

    #[test]
    fn a_photo_says_its_date_by_its_exif_before_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let inside = Inside::new(dir.path());
        let photo = dir.path().join("IMG_20240817_153012.jpg");
        fs::write(&photo, jpg_with_exif("2019:05:01 10:00:00")).unwrap();
        assert_eq!(own_date(&inside, &photo), day(2019, 5, 1, 600));

        fs::write(&photo, "sent without its Exif").unwrap();
        assert_eq!(own_date(&inside, &photo), day(2024, 8, 17, 930));
    }
}
