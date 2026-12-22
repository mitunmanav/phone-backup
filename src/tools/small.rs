//! Small copies of photos, for sending or sharing: chosen photos of a backup saved as JPGs at
//! most 2048 pixels long into its `exports/small` folder. The originals are only read. A copy
//! keeps the day it was taken and leaves out the rest of the photo's Exif, such as the place.

#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

use super::heic::{
    self, Decoded, MAX_FILE, MAX_PIXEL_BYTES, encode_jpg, ends_whole, name, read_at_most,
    same_time, set_time, tiff_of, unpanicked,
};
use crate::disk::{self, Bytes};
use crate::export::{EXPORTS, photo_date};
use crate::job::{self, JobError, par_map};
use crate::words::{self, files, size};
use crate::{a_link, store};
use std::fs;
use std::path::{Path, PathBuf};

/// The most pixels a copy is long, on its longer side.
pub const SMALL_LONG_SIDE: u32 = 2048;

/// The JPG quality of a copy.
const QUALITY: u8 = 85;

/// The folder of the backup's `exports` the copies go to.
const SMALL: &str = "small";

/// How many photos are read and made smaller side by side. Each may take up to
/// [`MAX_PIXEL_BYTES`] in memory while it is, so a few are enough.
const AT_ONCE: usize = 4;

const HEIC: [&str; 2] = ["heic", "heif"];
const OTHERS: [&str; 4] = ["jpg", "jpeg", "png", "webp"];

/// True for a photo a small copy can be made of, by its name.
pub fn can_be_small(path: &Path) -> bool {
    let ext = photo_date::extension(path);
    HEIC.contains(&ext.as_str()) || OTHERS.contains(&ext.as_str())
}

/// Makes a small copy of each of the `chosen` photos of the backup `folder` in `exports/small`,
/// in the folders it has on the phone. One already made of the photo as it is now is kept.
pub fn small_copies(
    folder: &Path,
    chosen: &[PathBuf],
    say: &dyn Fn(String),
) -> Result<String, JobError> {
    // The copies go into the backup, which no other run may change meanwhile.
    let _only_run = disk::lock_backup(folder)?;
    let out = folder.join(EXPORTS).join(SMALL);
    if !disk::no_link_below(folder, &out) {
        return Err(format!(
            concat!(
                "Cannot save copies to {}: ",
                a_link!(),
                " is in its way in the backup folder, so nothing was written."
            ),
            out.display()
        )
        .into());
    }
    let mut wanted: Vec<&PathBuf> = chosen
        .iter()
        .filter(|p| can_be_small(p) && disk::no_link_below(folder, p))
        .collect();
    wanted.sort();
    if wanted.is_empty() {
        return Err(NONE.to_string().into());
    }
    let jobs: Vec<(&PathBuf, PathBuf)> = wanted
        .into_iter()
        .map(|src| (src, target(folder, &out, src)))
        .collect();
    let mut t = Tally::default();
    for (n, batch) in jobs.chunks(AT_ONCE).enumerate() {
        if job::stopped() {
            break;
        }
        let from = n.saturating_mul(AT_ONCE);
        say(format!(
            "Making {} of {}…",
            words::count(from.saturating_add(1)),
            files(jobs.len())
        ));
        for (made, (src, dst)) in par_map(batch, make, &mut |_| {}).into_iter().zip(batch) {
            match made {
                Ok(Made::Before) => t.before = t.before.saturating_add(1),
                Ok(Made::Now(jpg)) => {
                    save(src, dst, &jpg).map_err(|e| {
                        format!(
                            "{} Could not save {}: {e}. The rest were not made.",
                            t.words(),
                            dst.display()
                        )
                    })?;
                    t.made = t.made.saturating_add(1);
                    let was = fs::metadata(src).map_or(0, |m| m.len());
                    t.was = [t.was, Bytes(was)].into_iter().sum();
                    t.now = [t.now, Bytes(jpg.len() as u64)].into_iter().sum();
                }
                Err(Why::Locked) => return Err(JobError::Locked),
                Err(Why::Unread) => t.unread.push(name(src)),
            }
        }
    }
    let said = t.words();
    match job::stopped() {
        true => Ok(format!("You stopped making copies. {said}")),
        false => Ok(said),
    }
}

const NONE: &str = "None of the chosen files is a photo. Choose JPG, PNG, WebP or HEIC photos.";

/// What came of the copies so far, for the message.
#[derive(Default)]
struct Tally {
    made: usize,
    before: usize,
    was: Bytes,
    now: Bytes,
    unread: Vec<String>,
}

impl Tally {
    fn words(&self) -> String {
        let copies = |n: usize| match n {
            1 => "1 small copy".to_string(),
            n => format!("{} small copies", words::count(n)),
        };
        let mut said = format!("Made {} in the backup's exports folder.", copies(self.made));
        if self.made > 0 {
            said += &format!(
                " They take {} instead of {}. Each keeps its date but not the place it was taken.",
                size(self.now.0),
                size(self.was.0)
            );
        }
        if self.before > 0 {
            said += &format!(
                " {} {} there from before.",
                words::count(self.before),
                words::were(self.before)
            );
        }
        if let Some(first) = self.unread.first() {
            said += &format!(
                " {} could not be read or {} too large, for example {first}.",
                files(self.unread.len()),
                words::were(self.unread.len())
            );
        }
        said
    }
}

enum Made {
    Now(Vec<u8>),
    /// The copy is there, whole, of the photo as it is now.
    Before,
}

enum Why {
    Locked,
    Unread,
}

/// The small copy of the photo `src`, unless `dst` is one already.
fn make((src, dst): &(&PathBuf, PathBuf)) -> Result<Made, Why> {
    if dst.is_file() && same_time(src, dst) && ends_whole(dst) {
        return Ok(Made::Before);
    }
    let listed = fs::metadata(src).map_or(0, |m| m.len());
    let data = match read_at_most(src, MAX_FILE, listed) {
        Ok(Some(data)) => data,
        Err(e) if JobError::of_io(&e) == Some(JobError::Locked) => return Err(Why::Locked),
        _ => return Err(Why::Unread),
    };
    let heic = HEIC.contains(&photo_date::extension(src).as_str());
    let taken = photo_date::name_date(&name(src)).map(|t| t.exif_words());
    // A damaged photo can make a decoder panic; only that photo is then left out.
    unpanicked(|| small_jpg(&data, heic, taken))
        .and_then(|jpg| jpg)
        .map(Made::Now)
        .map_err(|_| Why::Unread)
}

/// The photo in `data` as a small JPG, upright, with the date of its Exif, or else `taken`.
fn small_jpg(data: &[u8], heic: bool, taken: Option<String>) -> Result<Vec<u8>, String> {
    let photo = match heic {
        true => heic::decoded(data)?,
        false => decoded(data)?,
    };
    let taken = photo
        .exif
        .map(tiff_of)
        .and_then(|e| photo_date::exif_words(&e))
        .or(taken);
    let big = photo.picture;
    let small = match big.width().max(big.height()) > SMALL_LONG_SIDE {
        true => big.resize(
            SMALL_LONG_SIDE,
            SMALL_LONG_SIDE,
            image::imageops::FilterType::Lanczos3,
        ),
        false => big,
    };
    let exif = taken.map(|t| dated_exif(&t));
    // A profile for greys or inks says nothing about the red, green and blue written here.
    let icc = photo.icc.filter(|_| small.color().has_color());
    encode_jpg(&on_white(small), QUALITY, exif, icc).map(|(jpg, _)| jpg)
}

/// A JPG, PNG or WebP photo's pixels, upright, with its Exif and colour profile.
fn decoded(data: &[u8]) -> Result<Decoded, String> {
    use image::ImageDecoder;
    let said = |e: image::ImageError| e.to_string();
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .into_decoder()
        .map_err(said)?;
    // The picture's size is read from its header, before any pixels are made.
    if decoder.total_bytes() > MAX_PIXEL_BYTES {
        return Err("too large".into());
    }
    let exif = decoder.exif_metadata().ok().flatten();
    let icc = decoder.icc_profile().ok().flatten();
    let turn = decoder.orientation().map_err(said)?;
    let mut picture = image::DynamicImage::from_decoder(decoder).map_err(said)?;
    picture.apply_orientation(turn);
    Ok(Decoded { picture, exif, icc })
}

/// The picture without see-through parts, which a JPG cannot have: they show white, as on a page.
fn on_white(picture: image::DynamicImage) -> image::RgbImage {
    if !picture.color().has_alpha() {
        return picture.into_rgb8();
    }
    let rgba = picture.into_rgba8();
    image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let image::Rgba([r, g, b, a]) = *rgba.get_pixel(x, y);
        let over = |c: u8| -> u8 {
            let (c, a) = (u16::from(c), u16::from(a));
            let seen = c.saturating_mul(a);
            let white = u16::from(u8::MAX).saturating_mul(u16::from(u8::MAX).saturating_sub(a));
            let of_255 = seen.saturating_add(white).checked_div(u8::MAX.into());
            of_255.and_then(|c| u8::try_from(c).ok()).unwrap_or(u8::MAX)
        };
        image::Rgb([over(r), over(g), over(b)])
    })
}

/// Exif holding nothing but the date `taken` ("2024:08:17 15:30:12"), as the photo's date and
/// as the day it was taken.
fn dated_exif(taken: &str) -> Vec<u8> {
    // One little-endian entry of a folder (IFD): its tag, type, count and value or its place.
    let entry = |tag: u16, kind: u16, count: u32, value: u32| -> Vec<u8> {
        let mut e = tag.to_le_bytes().to_vec();
        e.extend(kind.to_le_bytes());
        e.extend(count.to_le_bytes());
        e.extend(value.to_le_bytes());
        e
    };
    const TEXT: u16 = 2;
    const PLACE: u16 = 4;
    // The first folder at 8 holds two entries (30 bytes), the Exif folder at 38 one (18 bytes),
    // and the date is after both.
    const EXIF_AT: u32 = 38;
    const DATE_AT: u32 = 56;
    const DATE_LEN: u32 = 20;
    let mut out = b"II*\0\x08\0\0\0".to_vec();
    out.extend(2_u16.to_le_bytes());
    out.extend(entry(0x0132, TEXT, DATE_LEN, DATE_AT));
    out.extend(entry(0x8769, PLACE, 1, EXIF_AT));
    out.extend([0; 4]);
    out.extend(1_u16.to_le_bytes());
    out.extend(entry(0x9003, TEXT, DATE_LEN, DATE_AT));
    out.extend([0; 4]);
    out.extend(taken.bytes().take(19));
    out.push(0);
    out
}

/// Where the copy of the photo `src` goes: in `out`, in the folders it has on the phone. One that
/// is no JPG gets `.jpg` after its whole name, so `a.png` and `a.heic` beside `a.jpg` each have a
/// copy of their own, always the same one.
fn target(folder: &Path, out: &Path, src: &Path) -> PathBuf {
    let plain = store::plain_path(src);
    let rel = plain
        .strip_prefix(folder.join("files"))
        .or_else(|_| plain.strip_prefix(folder))
        .unwrap_or(&plain);
    let mut to = out.join(rel).into_os_string();
    if !matches!(photo_date::extension(src).as_str(), "jpg" | "jpeg") {
        to.push(".jpg");
    }
    PathBuf::from(to)
}

/// Writes the copy whole, with the photo's own file time. Exports are ordinary files, also of a
/// backup with a password, as the app says where one is set.
fn save(src: &Path, dst: &Path, jpg: &[u8]) -> Result<(), String> {
    if let Some(dir) = dst.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    disk::write_whole(dst, jpg).map_err(|e| e.to_string())?;
    if let Ok(t) = fs::metadata(src).and_then(|m| m.modified()) {
        set_time(dst, t);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::password;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

    fn bytes_of(picture: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    /// A photo of `w` by `h` pixels saved as `rel` in a new backup folder.
    fn photo(root: &Path, rel: &str, w: u32, h: u32) -> PathBuf {
        let at = root.join("files").join(rel);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        let format = ImageFormat::from_path(&at).unwrap();
        disk::write_whole(&at, &bytes_of(&DynamicImage::new_rgb8(w, h), format)).unwrap();
        at
    }

    fn backup() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        (dir, root)
    }

    #[test]
    fn a_large_photo_gets_a_small_copy_and_stays_as_it_is() {
        let (_dir, root) = backup();
        let src = photo(&root, "DCIM/Camera/IMG_20240817_153012.jpg", 4000, 3000);
        let was = fs::read(&src).unwrap();

        let said = small_copies(&root, std::slice::from_ref(&src), &|_| {}).unwrap();

        let made = root.join("exports/small/DCIM/Camera/IMG_20240817_153012.jpg");
        assert_eq!(image::image_dimensions(&made).unwrap(), (2048, 1536));
        assert_eq!(fs::read(&src).unwrap(), was);
        assert!(said.starts_with("Made 1 small copy"), "{said}");
        let exif = image::ImageReader::open(&made)
            .unwrap()
            .into_decoder()
            .unwrap();
        let mut exif = exif;
        let exif = image::ImageDecoder::exif_metadata(&mut exif)
            .unwrap()
            .unwrap();
        assert_eq!(
            photo_date::exif_words(&exif).as_deref(),
            Some("2024:08:17 15:30:00")
        );
    }

    #[test]
    fn a_copy_made_before_is_kept_until_its_photo_changes() {
        let (_dir, root) = backup();
        let src = photo(&root, "a.jpg", 20, 10);
        let chosen = [src.clone()];
        small_copies(&root, &chosen, &|_| {}).unwrap();

        let again = small_copies(&root, &chosen, &|_| {}).unwrap();
        assert!(again.contains("1 was there from before"), "{again}");

        let file = fs::File::options().write(true).open(&src).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(90);
        file.set_modified(later).unwrap();
        drop(file);
        let changed = small_copies(&root, &chosen, &|_| {}).unwrap();
        assert!(changed.starts_with("Made 1 small copy"), "{changed}");
    }

    #[test]
    fn photos_that_differ_only_in_type_have_a_copy_each() {
        let root = Path::new("/b");
        let to = |rel: &str| target(root, Path::new("/b/exports/small"), &root.join(rel));

        assert_eq!(
            to("files/DCIM/a.jpg"),
            Path::new("/b/exports/small/DCIM/a.jpg")
        );
        assert_eq!(
            to("files/DCIM/a.png"),
            Path::new("/b/exports/small/DCIM/a.png.jpg")
        );
        assert_eq!(
            to("files/DCIM/a.heic"),
            Path::new("/b/exports/small/DCIM/a.heic.jpg")
        );
    }

    #[test]
    fn a_damaged_photo_is_named_and_the_rest_are_made() {
        let (_dir, root) = backup();
        let good = photo(&root, "good.jpg", 20, 10);
        let bad = photo(&root, "bad.jpg", 20, 10);
        disk::write_whole(&bad, b"not a photo").unwrap();

        let said = small_copies(&root, &[good, bad], &|_| {}).unwrap();

        assert!(said.starts_with("Made 1 small copy"), "{said}");
        assert!(said.contains("bad.jpg"), "{said}");
    }

    #[test]
    fn files_that_are_no_photos_are_refused_in_words() {
        let (_dir, root) = backup();
        let video = root.join("files/a.mp4");

        let refused = small_copies(&root, &[video], &|_| {}).unwrap_err();

        assert!(String::from(refused).contains("None of the chosen files"));
    }

    #[test]
    fn a_protected_photo_is_copied_out_only_small() {
        let (_dir, root) = backup();
        let src = photo(&root, "a.jpg", 20, 10);
        let jpg = fs::read(&src).unwrap();
        fs::remove_file(&src).unwrap();
        password::set_password(&root, "pw", password::Scope::All).unwrap();
        let sealed = store::write_file(&root, &src, &jpg).unwrap();

        small_copies(&root, &[sealed], &|_| {}).unwrap();
        password::forget(&root);

        assert!(image::open(root.join("exports/small/a.jpg")).is_ok());
    }

    #[test]
    fn see_through_parts_turn_white() {
        let mut picture = RgbaImage::new(2, 1);
        picture.put_pixel(1, 0, Rgba([0, 0, 0, 255]));

        let rgb = on_white(picture.into());

        assert_eq!(rgb.get_pixel(0, 0).0, [255, 255, 255]);
        assert_eq!(rgb.get_pixel(1, 0).0, [0, 0, 0]);
    }

    #[test]
    fn the_date_is_all_a_copy_says_about_its_photo() {
        let exif = dated_exif("2024:08:17 15:30:12");

        assert_eq!(
            photo_date::exif_words(&exif).as_deref(),
            Some("2024:08:17 15:30:12")
        );
        assert_eq!(exif.len(), 76);
    }
}
