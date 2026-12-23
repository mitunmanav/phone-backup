//! HEIC photos to JPG, kept inside the backup.

use crate::job::{JobError, par_map};
use crate::words::files;
use crate::{restore, store, words};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The most Exif a JPG can hold: one APP1 segment of 65,535 bytes, less its length and name.
const EXIF_MAX: usize = 65_527;

/// The biggest colour profile a JPG can hold: 255 APP2 segments, each less its length, name and
/// numbers. A bigger one would fail the whole JPG.
const ICC_MAX: usize = 255 * 65_519;

/// The biggest HEIC file converted: the whole file is read into memory first.
const MAX_FILE: u64 = 100 * 1024 * 1024;

/// The most memory a picture's pixels may take while it is converted: the decoder's copy, a
/// byte for each colour (and alpha) of each pixel, and the RGB copy made of it for the JPG,
/// three more. A picture over this (or a damaged or made-up size) could use up the computer's
/// memory and close the app. A 100 megapixel colour photo fits.
const MAX_PIXEL_BYTES: u64 = 600_000_000;

/// What [`to_jpg_bytes`] says for a picture over [`MAX_PIXEL_BYTES`].
const TOO_LARGE: &str = "too large";

/// Saves a JPG of every HEIC photo in the backup under its `jpg` folder, keeping the photo's
/// date and location (its Exif) and the file's time. JPGs already there are kept. Stops when
/// the Tools page's Stop button is pressed.
pub fn heic_to_jpg(folder: &Path, say: &dyn Fn(String)) -> Result<String, JobError> {
    // The JPGs go into the backup, which no other run may change meanwhile.
    let _only_run = crate::disk::lock_backup(folder)?;
    heic_until(folder, say, &crate::job::stopped)
}

/// [`heic_to_jpg`], ending early when `stop` answers true.
fn heic_until(
    folder: &Path,
    say: &dyn Fn(String),
    stop: &dyn Fn() -> bool,
) -> Result<String, JobError> {
    let listing = restore::backup_listing(folder, None)?;
    // What could not be read may hold HEIC photos too.
    let left_out = listing.note().map(|n| format!(" {n}")).unwrap_or_default();
    let (heic, sizes): (Vec<PathBuf>, Vec<u64>) = listing
        .files
        .into_iter()
        .filter(|(p, ..)| is_heic(folder, p))
        .map(|(p, n, _)| (p, n))
        .unzip();
    if heic.is_empty() {
        return Ok(format!("This backup has no HEIC photos.{left_out}"));
    }
    let targets = targets(folder, &heic);
    let photos = Photos {
        folder,
        heic: &heic,
        targets: &targets,
        say,
    };
    let mut had = 0;
    let mut t = Tally::default();
    // Photos read and waiting to be converted side by side, and the memory they will take.
    let mut batch = Vec::new();
    let mut held = 0;
    for (i, ((src, dst), &bytes)) in heic.iter().zip(&targets).zip(&sizes).enumerate() {
        if stop() {
            break;
        }
        photos.say_converting(i);
        match converted_before(folder, src, dst) {
            Ok(true) => {
                had += 1;
                continue;
            }
            Ok(false) => {}
            Err(e) => {
                // The photos before it are saved first, as they were read first.
                photos.convert(std::mem::take(&mut batch), &mut t, stop);
                t.failed.push((dst.clone(), e));
                break;
            }
        }
        let work = if bytes > MAX_FILE {
            Work::TooBig
        } else {
            match read_at_most(src, MAX_FILE, bytes) {
                Ok(Some(data)) => Work::Convert(data),
                // It grew past the limit since it was listed.
                Ok(None) => Work::TooBig,
                Err(e) if JobError::of_io(&e) == Some(JobError::Locked) => {
                    // The photos read before it are still saved.
                    photos.convert(std::mem::take(&mut batch), &mut t, stop);
                    return Err(JobError::Locked);
                }
                Err(_) => Work::Unread,
            }
        };
        let need = work.memory();
        if !batch.is_empty() && (batch.len() == AT_ONCE || held + need > MEMORY_AT_ONCE) {
            held = 0;
            photos.convert(std::mem::take(&mut batch), &mut t, stop);
            if !t.failed.is_empty() {
                break;
            }
        }
        held += need;
        batch.push((i, work));
    }
    if t.failed.is_empty() {
        photos.convert(batch, &mut t, stop);
    }
    let Tally {
        made,
        unread,
        too_big,
        bare,
        failed,
    } = t;
    let mut msg = format!("Saved {} as JPG in the backup's jpg folder.", files(made));
    if had > 0 {
        msg += &format!(" {} {} converted before.", files(had), words::were(had));
    }
    if !unread.is_empty() {
        msg += &format!(
            " {} could not be read, for example {}. This converter reads 8-bit HEIC photos only.",
            files(unread.len()),
            unread[..unread.len().min(3)].join(", ")
        );
    }
    if bare > 0 {
        msg += &format!(
            " {} {} saved without the photo's date and location details.",
            match bare {
                1 => "1 JPG".to_string(),
                n => format!("{} JPGs", words::count(n)),
            },
            words::were(bare)
        );
    }
    if !too_big.is_empty() {
        msg += &format!(
            " {} {} too large to convert, for example {}.",
            files(too_big.len()),
            words::were(too_big.len()),
            too_big[..too_big.len().min(3)].join(", ")
        );
    }
    if let Some(((dst, e), others)) = failed.split_first() {
        msg += &format!(" Could not save {}: {e}.", dst.display());
        if !others.is_empty() {
            let names: Vec<String> = others.iter().map(|(dst, _)| name(dst)).collect();
            msg += &format!(
                " {} could not be saved either: {}.",
                files(others.len()),
                names.join(", ")
            );
        }
        if had + made + unread.len() + too_big.len() + failed.len() < heic.len() {
            msg += " The rest were not converted.";
        }
        return Err(msg.into());
    }
    msg += &left_out;
    if stop() {
        msg = format!("You stopped converting. {msg}");
    }
    Ok(msg)
}

/// The most photos read ahead to be converted side by side.
const AT_ONCE: usize = 8;

/// The most memory the photos read ahead may take together, their files and their pixels: what
/// the largest photo converted takes alone. Converting several small photos at once then needs
/// no more memory than one large one always could; a large one is converted with fewer beside it.
const MEMORY_AT_ONCE: u64 = MAX_FILE + MAX_PIXEL_BYTES;

/// What is to be done with one photo read ahead.
enum Work {
    Convert(zeroize::Zeroizing<Vec<u8>>),
    /// Its file is over [`MAX_FILE`].
    TooBig,
    Unread,
}

impl Work {
    /// The memory converting it takes: its file, and its pixels as its header gives their size.
    fn memory(&self) -> u64 {
        match self {
            Work::Convert(data) => (data.len() as u64).saturating_add(pixel_bytes(data)),
            Work::TooBig | Work::Unread => 0,
        }
    }
}

/// What the conversions did so far, for the message.
#[derive(Default)]
struct Tally {
    made: usize,
    unread: Vec<String>,
    too_big: Vec<String>,
    /// JPGs saved without the photo's Exif: its date and location.
    bare: usize,
    /// JPGs that could not be saved, and why.
    failed: Vec<(PathBuf, String)>,
}

/// The photos of one conversion, and where their JPGs go.
struct Photos<'a> {
    folder: &'a Path,
    heic: &'a [PathBuf],
    targets: &'a [PathBuf],
    say: &'a dyn Fn(String),
}

impl Photos<'_> {
    fn say_converting(&self, i: usize) {
        (self.say)(format!(
            "Converting {} of {}…",
            words::count(i + 1),
            files(self.heic.len())
        ));
    }

    /// Converts the photos of `batch` (each with its number) side by side, then saves their
    /// JPGs in order. After one that cannot be saved the others still are, as they are converted
    /// already, unless the reason is not that one file's ([`only_this_file`]). Ends early too
    /// when `stop` answers true after a save. The job is to end when any could not be saved.
    fn convert(&self, batch: Vec<(usize, Work)>, t: &mut Tally, stop: &dyn Fn() -> bool) {
        let mut shown = usize::MAX;
        let jpgs = par_map(
            &batch,
            |(_, work)| match work {
                Work::Convert(data) => Some(to_jpg_bytes(data)),
                Work::TooBig | Work::Unread => None,
            },
            &mut |n| {
                if n != shown && n < batch.len() {
                    shown = n;
                    self.say_converting(batch[n].0);
                }
            },
        );
        let mut tried = false;
        for ((i, work), jpg) in batch.iter().zip(jpgs) {
            // What was converted when Stop was pressed is worth one save, as before a first one.
            if tried && stop() {
                break;
            }
            let (Some(src), Some(dst)) = (self.heic.get(*i), self.targets.get(*i)) else {
                continue;
            };
            let (jpg, kept) = match (work, jpg) {
                (_, Some(Ok(jpg))) => jpg,
                (Work::TooBig, _) => {
                    t.too_big.push(name(src));
                    continue;
                }
                (_, Some(Err(e))) if e == TOO_LARGE => {
                    t.too_big.push(name(src));
                    continue;
                }
                _ => {
                    t.unread.push(name(src));
                    continue;
                }
            };
            tried = true;
            match save(self.folder, src, dst, &jpg) {
                Ok(()) => {
                    t.made += 1;
                    t.bare += usize::from(!kept);
                }
                Err(e) => {
                    t.failed.push((dst.clone(), e.to_string()));
                    if !only_this_file(&e) {
                        break;
                    }
                }
            }
        }
    }
}

/// True when a save failed for a reason of that one file's: another program has it open, it may
/// not be changed, or its name is taken by a folder. Anything else (a full, write-protected or
/// unplugged drive, a backup that was locked) would stop the next save too.
fn only_this_file(e: &std::io::Error) -> bool {
    use std::io::ErrorKind as Kind;
    // A sharing or lock violation, which has no kind of its own.
    let held = cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33));
    let kind = matches!(
        e.kind(),
        Kind::PermissionDenied
            | Kind::IsADirectory
            | Kind::NotADirectory
            | Kind::DirectoryNotEmpty
            | Kind::AlreadyExists
            | Kind::InvalidFilename
    );
    // A locked backup's error has a kind of the above.
    JobError::of_io(e).is_none() && (held || kind)
}

/// The photo at `src`, or None when it holds more than `limit` bytes: it may have grown since it
/// was listed at `listed` bytes, so no more than `limit` is ever read.
fn read_at_most(
    src: &Path,
    limit: u64,
    listed: u64,
) -> std::io::Result<Option<zeroize::Zeroizing<Vec<u8>>>> {
    use std::io::Read;
    let room = usize::try_from(listed.min(limit)).unwrap_or(0);
    let mut data = zeroize::Zeroizing::new(Vec::with_capacity(room));
    store::open(src)?
        .take(limit.saturating_add(1))
        .read_to_end(&mut data)?;
    Ok((data.len() as u64 <= limit).then_some(data))
}

/// The memory a photo's pixels take while it is converted (see [`MAX_PIXEL_BYTES`]), from its
/// header alone. 0 when the header cannot be read: the photo then fails before any pixels are
/// made, as it does when they would be over the limit.
fn pixel_bytes(data: &[u8]) -> u64 {
    let pixels = unpanicked(|| {
        let mut d = decoder(data);
        d.decode_headers().ok()?;
        let colours = d.colorspace().map_or(4, |c| c.num_components());
        Some(
            (d.width()? as u64)
                .saturating_mul(d.height()? as u64)
                .saturating_mul((colours as u64).saturating_add(3)),
        )
    });
    match pixels {
        Ok(Some(n)) if n <= MAX_PIXEL_BYTES => n,
        _ => 0,
    }
}

/// A HEIC or HEIF photo the Tools page converts: not hidden and not in the phone's trash,
/// the same photos the export sorts.
fn is_heic(folder: &Path, path: &Path) -> bool {
    let plain = store::plain_path(path);
    let hidden = plain
        .strip_prefix(folder)
        .unwrap_or(&plain)
        .iter()
        .any(|c| c.to_string_lossy().starts_with('.'));
    !hidden
        && plain
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("heic") || e.eq_ignore_ascii_case("heif"))
}

/// Where each photo's JPG goes: `jpg/<path>.jpg`. When two photos would share a JPG (`x.heic`
/// and `x.heif`), the later ones keep their whole name: `x.heif.jpg`.
fn targets(folder: &Path, heic: &[PathBuf]) -> Vec<PathBuf> {
    let out_root = folder.join("jpg");
    let mut seen: HashMap<String, usize> = HashMap::new();
    heic.iter()
        .map(|src| {
            let plain = store::plain_path(src);
            let rel = plain.strip_prefix(folder).unwrap_or(&plain);
            let dst = out_root.join(rel).with_extension("jpg");
            let n = seen
                .entry(crate::disk::fold_case(&dst.to_string_lossy()))
                .or_default();
            *n += 1;
            if *n == 1 {
                return dst;
            }
            let mut whole = out_root.join(rel).into_os_string();
            whole.push(".jpg");
            PathBuf::from(whole)
        })
        .collect()
}

/// True when the JPG of `src` is already in the backup, whole, and made from the photo as it is
/// now. A plain JPG left in a backup whose password now protects it is sealed here. Err when it
/// cannot be sealed.
fn converted_before(folder: &Path, src: &Path, dst: &Path) -> Result<bool, String> {
    let Some(at) = store::stored(dst) else {
        return Ok(false);
    };
    // Each JPG is given its photo's time, so another time means the photo changed since.
    if !same_time(src, &at) {
        return Ok(false);
    }
    // Sealed or not, asked here and not in store: a sealed JPG is whole, as its seal checks
    // every chunk, while a plain one may be cut short and may still need sealing.
    if store::is_sealed(&at) {
        return Ok(true);
    }
    // Earlier versions wrote the file in place, so a crash could leave half a JPG.
    if !ends_whole(&at) {
        return Ok(false);
    }
    match store::seal_in(folder, &at).map_err(|e| e.to_string())? {
        None => Ok(true),
        Some(k) => {
            let mtime = fs::metadata(&at).and_then(|m| m.modified()).ok();
            let sealed = store::copy_plain(&at, &at, Some(&k)).map_err(|e| e.to_string())?;
            fs::remove_file(&at).map_err(|e| e.to_string())?;
            // The copy was made with this time; it is set only when the drive did not keep it.
            if let Some(t) = mtime
                && fs::metadata(&sealed).and_then(|m| m.modified()).ok() != Some(t)
            {
                set_time(&sealed, t);
            }
            Ok(true)
        }
    }
}

/// Writes the JPG whole, sealed when the backup's password protects it, with the photo's time.
fn save(folder: &Path, src: &Path, dst: &Path, jpg: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = dst.parent() {
        fs::create_dir_all(dir)?;
    }
    let at = store::write_file(folder, dst, jpg)?;
    if let Ok(t) = fs::metadata(src).and_then(|m| m.modified()) {
        set_time(&at, t);
    }
    Ok(())
}

/// True when the file ends with a JPG's end mark. Only the last two bytes are read.
fn ends_whole(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let mut end = [0; 2];
    fs::File::open(path)
        .and_then(|mut f| {
            f.seek(SeekFrom::End(-2))?;
            f.read_exact(&mut end)
        })
        .is_ok_and(|()| end == [0xff, 0xd9])
}

/// True when both files have the same time, give or take the 2 seconds an older drive keeps.
fn same_time(a: &Path, b: &Path) -> bool {
    let time = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    match (time(a), time(b)) {
        (Some(a), Some(b)) => {
            let apart = a.duration_since(b).or_else(|_| b.duration_since(a));
            apart.is_ok_and(|d| d <= std::time::Duration::from_secs(2))
        }
        // A time that cannot be read is no sign of a change.
        _ => true,
    }
}

fn set_time(path: &Path, t: std::time::SystemTime) {
    crate::disk::count_open(path);
    if let Ok(f) = fs::File::options().write(true).open(path) {
        let _ = f.set_modified(t);
    }
}

fn name(path: &Path) -> String {
    store::plain_path(path)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// A HEIC photo's bytes as a JPG, upright, with its Exif, and whether the Exif was kept.
fn to_jpg_bytes(data: &[u8]) -> Result<(Vec<u8>, bool), String> {
    // A damaged photo can make the decoder panic; that photo is then one that could not be
    // read, and the rest are still converted.
    unpanicked(|| decoded_to_jpg(data))?
}

/// For the fuzz targets in fuzz/: converts any bytes as a HEIC photo, and rewrites them as its
/// Exif. Only pictures of a few million pixels are converted: one as big as the app takes needs
/// most of a gigabyte, and what is tried here is the reading, not the size.
#[cfg(feature = "fuzzing")]
pub fn fuzz_heic(data: &[u8]) {
    let pixels = unpanicked(|| {
        let mut d = decoder(data);
        d.decode_headers().ok()?;
        d.width()?.checked_mul(d.height()?)
    });
    if matches!(pixels, Ok(Some(n)) if n <= 1 << 22) {
        let _ = to_jpg_bytes(data);
    }
    let _ = upright(data.to_vec());
}

/// Runs `f`, with a panic as an error.
fn unpanicked<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .map_err(|_| "the picture could not be decoded".to_string())
}

/// A decoder of the photo `data`. It takes as much image data as a photo the app converts can
/// hold: its default stops at 16 MiB, less than many large phone photos have.
fn decoder(
    data: &[u8],
) -> zune_heic::HeifDecoder<zune_heic::zune_core::bytestream::ZCursor<&[u8]>> {
    use zune_heic::zune_core::{bytestream::ZCursor, options::DecoderOptions};
    let options = DecoderOptions::default().set_hevc_max_mdat_size(MAX_FILE as usize);
    zune_heic::HeifDecoder::new_with_options(ZCursor::new(data), options)
}

fn decoded_to_jpg(data: &[u8]) -> Result<(Vec<u8>, bool), String> {
    let mut d = decoder(data);
    // The picture's size is read from its header, before any pixels are made.
    d.decode_headers().map_err(|e| format!("{e:?}"))?;
    let colours = d.colorspace().map(|c| c.num_components());
    header_size_ok(d.width(), d.height(), colours)?;
    let pixels = d.decode().map_err(|e| format!("{e:?}"))?;
    let (Some(w), Some(h), Some(cs)) = (d.width(), d.height(), d.colorspace()) else {
        return Err("no size".into());
    };
    let (w, h) = (
        u32::try_from(w).map_err(|_| "too wide")?,
        u32::try_from(h).map_err(|_| "too tall")?,
    );
    let img: Option<image::DynamicImage> = match cs.num_components() {
        1 => image::GrayImage::from_raw(w, h, pixels).map(Into::into),
        2 => image::GrayAlphaImage::from_raw(w, h, pixels).map(Into::into),
        3 => image::RgbImage::from_raw(w, h, pixels).map(Into::into),
        4 => image::RgbaImage::from_raw(w, h, pixels).map(Into::into),
        _ => None,
    };
    let rgb = img.ok_or("unexpected pixel layout")?.into_rgb8();
    // The decoder has already turned the picture upright.
    encode_jpg(
        &rgb,
        d.exif_data().map(|e| upright(e.clone())),
        d.icc_data().cloned(),
    )
}

/// A picture's size from its header, before any pixels are made: one whose pixels would take
/// over [`MAX_PIXEL_BYTES`], or with no size to check, is refused, since its pixels could fill
/// the memory. `colours` is how many values each pixel has (4 when the header does not say).
fn header_size_ok(
    w: Option<usize>,
    h: Option<usize>,
    colours: Option<usize>,
) -> Result<(), String> {
    match (w, h) {
        (Some(w), Some(h)) if too_big(w, h, colours.unwrap_or(4)) => Err(TOO_LARGE.into()),
        (Some(_), Some(_)) => Ok(()),
        _ => Err("no size".into()),
    }
}

/// True when the pixels of a picture of `w` by `h`, with `colours` values each, would take over
/// [`MAX_PIXEL_BYTES`] while it is converted.
fn too_big(w: usize, h: usize, colours: usize) -> bool {
    (w as u64)
        .saturating_mul(h as u64)
        .saturating_mul((colours as u64).saturating_add(3))
        > MAX_PIXEL_BYTES
}

/// A picture as a JPG of quality 90 in memory, and whether `exif` is in it: none given, too big
/// for a JPG, or refused by the encoder leaves it out. The colour profile `icc` goes in with it
/// when it fits, so a photo taken in a wide colour space keeps its colours.
fn encode_jpg(
    rgb: &image::RgbImage,
    exif: Option<Vec<u8>>,
    icc: Option<Vec<u8>>,
) -> Result<(Vec<u8>, bool), String> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
    let kept = exif
        .filter(|e| e.len() <= EXIF_MAX)
        .is_some_and(|exif| enc.set_exif_metadata(exif).is_ok());
    if let Some(icc) = icc.filter(|p| p.len() <= ICC_MAX) {
        let _ = enc.set_icc_profile(icc);
    }
    enc.write_image(
        rgb,
        rgb.width(),
        rgb.height(),
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| e.to_string())?;
    Ok((out, kept))
}

/// True for the start of Exif's own data: a TIFF header, little- or big-endian.
fn is_tiff(b: &[u8]) -> bool {
    b.starts_with(b"II*\0") || b.starts_with(b"MM\0*")
}

/// The Exif from a HEIC file without what may come before its TIFF header: the 4-byte offset
/// HEIF puts in front, and "Exif\0\0". A JPG adds its own "Exif\0\0".
fn tiff_of(exif: Vec<u8>) -> Vec<u8> {
    let after_name = |b: &[u8]| b.strip_prefix(b"Exif\0\0").map(<[u8]>::to_vec);
    if is_tiff(&exif) {
        return exif;
    }
    if let Some(rest) = after_name(&exif) {
        return rest;
    }
    let start = exif
        .get(..4)
        .map(|n| 4 + u32::from_be_bytes([n[0], n[1], n[2], n[3]]) as usize);
    match start.and_then(|s| exif.get(s..)) {
        Some(rest) if is_tiff(rest) => rest.to_vec(),
        Some(rest) => after_name(rest).filter(|t| is_tiff(t)).unwrap_or(exif),
        None => exif,
    }
}

/// Sets the Exif orientation (tag 0x0112 in the first IFD) to 1, "as stored", so viewers do not
/// turn an already upright picture a second time.
fn upright(exif: Vec<u8>) -> Vec<u8> {
    let mut exif = tiff_of(exif);
    if !is_tiff(&exif) {
        return exif;
    }
    let le = exif.starts_with(b"II");
    let u16_at = |b: &[u8], i: usize| {
        let x = [*b.get(i)?, *b.get(i + 1)?];
        Some(if le {
            u16::from_le_bytes(x)
        } else {
            u16::from_be_bytes(x)
        })
    };
    let u32_at = |b: &[u8], i: usize| {
        let x = [*b.get(i)?, *b.get(i + 1)?, *b.get(i + 2)?, *b.get(i + 3)?];
        Some(if le {
            u32::from_le_bytes(x)
        } else {
            u32::from_be_bytes(x)
        })
    };
    let Some(ifd) = u32_at(&exif, 4).map(|o| o as usize) else {
        return exif;
    };
    for k in 0..u16_at(&exif, ifd).unwrap_or(0) as usize {
        let entry = ifd + 2 + 12 * k;
        if u16_at(&exif, entry) == Some(0x0112) && entry + 10 <= exif.len() {
            let one = if le {
                1u16.to_le_bytes()
            } else {
                1u16.to_be_bytes()
            };
            exif[entry + 8..entry + 10].copy_from_slice(&one);
        }
    }
    exif
}

#[cfg(test)]
mod damaged;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::password;

    /// Little-endian Exif with one entry: orientation 6, padded to `len` bytes.
    fn exif(len: usize) -> Vec<u8> {
        let mut e = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec();
        e.resize(len.max(e.len()), 0);
        e
    }

    fn picture() -> image::RgbImage {
        image::RgbImage::from_pixel(4, 3, image::Rgb([200, 30, 30]))
    }

    fn put(root: &Path, rel: &str, body: &[u8]) -> PathBuf {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn exif_orientation_becomes_upright() {
        assert_eq!(upright(exif(0))[18..20], [1, 0]);
        let be = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0".to_vec();
        assert_eq!(upright(be)[18..20], [0, 1]);
        assert_eq!(upright(b"junk".to_vec()), b"junk");
    }

    #[test]
    fn exif_with_heif_s_offset_or_its_name_in_front_is_still_made_upright() {
        let mut offset = vec![0, 0, 0, 6];
        offset.extend_from_slice(b"Exif\0\0");
        offset.extend(exif(0));
        let mut named = b"Exif\0\0".to_vec();
        named.extend(exif(0));
        let mut bare_offset = vec![0, 0, 0, 0];
        bare_offset.extend(exif(0));

        for e in [offset, named, bare_offset] {
            let fixed = upright(e);
            assert!(fixed.starts_with(b"II*\0"));
            assert_eq!(fixed[18..20], [1, 0]);
        }
    }

    #[test]
    fn a_picture_that_makes_the_decoder_panic_is_only_unread() {
        let failed = unpanicked(|| -> u8 { panic!("bad picture") });
        assert!(failed.is_err());
        assert_eq!(unpanicked(|| 7), Ok(7));
    }

    #[test]
    fn a_jpg_keeps_exif_that_fits() {
        let (jpg, _) = encode_jpg(&picture(), Some(exif(100)), None).unwrap();
        assert!(jpg.windows(6).any(|w| w == b"Exif\0\0"));
        assert_eq!(image::load_from_memory(&jpg).unwrap().width(), 4);
    }

    #[test]
    fn exif_too_big_for_a_jpg_is_left_out() {
        let (jpg, _) = encode_jpg(&picture(), Some(exif(EXIF_MAX + 1)), None).unwrap();
        assert!(!jpg.windows(6).any(|w| w == b"Exif\0\0"));
        let back = image::load_from_memory(&jpg).unwrap();
        assert_eq!((back.width(), back.height()), (4, 3));
    }

    #[test]
    fn a_jpg_saved_without_its_photo_details_is_counted() {
        // Each JPG made says whether the photo's details went in; heic_until counts the ones
        // that did not.
        let (with, kept) = encode_jpg(&picture(), Some(exif(100)), None).unwrap();
        assert!(kept && with.windows(6).any(|w| w == b"Exif\0\0"));
        let (without, kept) = encode_jpg(&picture(), None, None).unwrap();
        assert!(!kept && !without.windows(6).any(|w| w == b"Exif\0\0"));
        let (_, kept) = encode_jpg(&picture(), Some(exif(EXIF_MAX + 1)), None).unwrap();
        assert!(!kept);
    }

    #[test]
    fn a_jpg_keeps_the_photos_colour_profile() {
        let profile = b"a made-up colour profile".to_vec();

        let (with, _) = encode_jpg(&picture(), None, Some(profile.clone())).unwrap();
        let (without, _) = encode_jpg(&picture(), None, None).unwrap();

        let segment = [&b"ICC_PROFILE\0\x01\x01"[..], &profile].concat();
        assert!(with.windows(segment.len()).any(|w| w == segment));
        assert!(!without.windows(12).any(|w| w == b"ICC_PROFILE\0"));
        assert_eq!(image::load_from_memory(&with).unwrap().width(), 4);
    }

    #[test]
    fn a_colour_profile_too_big_for_a_jpg_is_left_out() {
        let (jpg, _) = encode_jpg(&picture(), None, Some(vec![0; ICC_MAX + 1])).unwrap();

        assert!(!jpg.windows(12).any(|w| w == b"ICC_PROFILE\0"));
    }

    #[test]
    fn heic_and_heif_of_one_name_get_their_own_jpg() {
        let root = Path::new("backup");
        let heic = [
            root.join("files/DCIM/x.heic"),
            root.join("files/DCIM/x.HEIF"),
            root.join("files/DCIM/y.heic.pbenc"),
        ];
        let jpg = root.join("jpg/files/DCIM");
        assert_eq!(
            targets(root, &heic),
            [jpg.join("x.jpg"), jpg.join("x.HEIF.jpg"), jpg.join("y.jpg")]
        );
    }

    #[test]
    fn skips_hidden_and_trashed_photos() {
        let root = Path::new("backup");
        assert!(is_heic(root, &root.join("files/DCIM/a.HEIC")));
        assert!(is_heic(root, &root.join("files/DCIM/a.heif.pbenc")));
        assert!(!is_heic(
            root,
            &root.join("files/DCIM/.trashed-1700000000-a.heic")
        ));
        assert!(!is_heic(root, &root.join("files/.thumbs/a.heic")));
        assert!(!is_heic(root, &root.join("files/DCIM/a.jpg")));
    }

    #[test]
    fn a_jpg_in_a_protected_backup_is_only_saved_sealed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let src = put(root, "files/DCIM/x.heic", b"heic");
        password::set_password(root, "pw", password::Scope::All).unwrap();
        let dst = root.join("jpg/files/DCIM/x.jpg");

        save(root, &src, &dst, b"\xff\xd8jpg\xff\xd9").unwrap();
        let read = store::read_file(&dst);
        password::forget(root);

        assert!(!dst.exists());
        assert!(store::stored(&dst).is_some_and(|p| store::is_sealed(&p)));
        assert_eq!(*read.unwrap(), b"\xff\xd8jpg\xff\xd9");
        let names: Vec<_> = fs::read_dir(dst.parent().unwrap()).unwrap().collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn a_plain_jpg_left_in_a_protected_backup_is_sealed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        password::set_password(root, "pw", password::Scope::All).unwrap();
        let src = put(root, "files/x.heic", b"heic");
        let dst = put(root, "jpg/files/x.jpg", b"\xff\xd8jpg\xff\xd9");
        let made = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        set_time(&src, made);
        set_time(&dst, made);
        let jpgs = root.join("jpg");
        let opened = crate::disk::opened_under(&jpgs);

        let before = converted_before(root, &src, &dst);
        password::forget(root);

        assert_eq!(before, Ok(true));
        assert!(!dst.exists());
        let sealed = store::stored(&dst).unwrap();
        assert!(store::is_sealed(&sealed));
        assert_eq!(fs::metadata(&sealed).unwrap().modified().unwrap(), made);
        // The copy got its time as it was made, so it is not opened again to set it.
        assert_eq!(crate::disk::opened_under(&jpgs), opened);
    }

    #[test]
    fn half_a_jpg_or_a_side_file_is_not_converted_before() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let src = put(root, "files/x.heic", b"heic");
        let dst = root.join("jpg/files/x.jpg");
        put(root, "jpg/files/x.jpg.part", b"\xff\xd8jpg\xff\xd9");
        assert_eq!(converted_before(root, &src, &dst), Ok(false));
        put(root, "jpg/files/x.jpg", b"\xff\xd8jp");
        assert_eq!(converted_before(root, &src, &dst), Ok(false));
        put(root, "jpg/files/x.jpg", b"\xff\xd8jpg\xff\xd9");
        assert_eq!(converted_before(root, &src, &dst), Ok(true));
        put(root, "jpg/files/y.jpg", b"\xff");
        assert!(!ends_whole(&root.join("jpg/files/y.jpg")));
    }

    #[test]
    fn a_photo_changed_since_its_jpg_was_made_is_converted_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let src = put(root, "files/x.heic", b"heic");
        let dst = put(root, "jpg/files/x.jpg", b"\xff\xd8jpg\xff\xd9");
        let made = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        set_time(&dst, made);

        set_time(&src, made + std::time::Duration::from_secs(1));
        assert_eq!(converted_before(root, &src, &dst), Ok(true));
        set_time(&src, made + std::time::Duration::from_secs(3600));
        assert_eq!(converted_before(root, &src, &dst), Ok(false));
    }

    #[test]
    fn a_photo_that_cannot_be_read_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "files/DCIM/bad.heic", b"not a picture");
        put(root, "files/DCIM/.trashed-1-x.heic", b"not a picture");

        let msg = heic_until(root, &|_| {}, &|| false).unwrap();

        assert_eq!(
            msg,
            "Saved 0 files as JPG in the backup's jpg folder. 1 file could not be read, for example bad.heic. This converter reads 8-bit HEIC photos only."
        );
        assert!(
            !root
                .join("jpg")
                .join("files")
                .join("DCIM")
                .join("bad.jpg")
                .exists()
        );
    }

    #[test]
    fn a_photo_whose_header_gives_no_size_is_not_decoded() {
        assert_eq!(header_size_ok(Some(8_064), Some(6_048), Some(3)), Ok(()));
        assert_eq!(
            header_size_ok(Some(20_000), Some(20_000), Some(3)),
            Err(TOO_LARGE.into())
        );
        assert_eq!(header_size_ok(None, Some(10), None), Err("no size".into()));
        assert_eq!(header_size_ok(Some(10), None, None), Err("no size".into()));
        assert_eq!(header_size_ok(None, None, None), Err("no size".into()));
    }

    #[test]
    fn a_150_megapixel_photo_is_refused_before_its_pixels_are_made() {
        assert_eq!(
            header_size_ok(Some(15_000), Some(10_000), Some(3)),
            Err(TOO_LARGE.into())
        );
        assert_eq!(header_size_ok(Some(12_000), Some(8_000), Some(3)), Ok(()));
        assert_eq!(
            header_size_ok(Some(12_000), Some(8_000), None),
            Err(TOO_LARGE.into())
        );
    }

    #[test]
    fn a_photo_too_large_to_convert_is_skipped_and_named() {
        assert!(too_big(20_000, 20_000, 3));
        assert!(too_big(usize::MAX, usize::MAX, usize::MAX));
        assert!(!too_big(8_064, 6_048, 3));
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let big = put(root, "files/DCIM/huge.heic", b"");
        fs::File::options()
            .write(true)
            .open(&big)
            .unwrap()
            .set_len(MAX_FILE + 1)
            .unwrap();

        let msg = heic_until(root, &|_| {}, &|| false).unwrap();

        assert_eq!(
            msg,
            "Saved 0 files as JPG in the backup's jpg folder. 1 file was too large to convert, for example huge.heic."
        );
    }

    const TWO_COLORS: &[u8] = include_bytes!("../../tests/it/data/two-colors.heic");

    #[test]
    fn many_photos_are_converted_side_by_side_and_named_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for i in 0..20 {
            put(root, &format!("files/DCIM/p{i:02}.heic"), TWO_COLORS);
        }
        // Read 8th and 10th, on either side of where the first photos converted together end.
        put(root, "files/DCIM/p065.heic", b"not a picture");
        put(root, "files/DCIM/p075.heic", b"not a picture");
        let big = put(root, "files/DCIM/p10x.heic", b"");
        fs::File::options()
            .write(true)
            .open(&big)
            .unwrap()
            .set_len(MAX_FILE + 1)
            .unwrap();

        let msg = heic_until(root, &|_| {}, &|| false).unwrap();

        assert!(msg.starts_with("Saved 20 files as JPG"), "{msg}");
        assert!(
            msg.contains("2 files could not be read, for example p065.heic, p075.heic."),
            "{msg}"
        );
        assert!(
            msg.contains("1 file was too large to convert, for example p10x.heic."),
            "{msg}"
        );
        for i in 0..20 {
            let jpg = root.join(format!("jpg/files/DCIM/p{i:02}.jpg"));
            assert!(ends_whole(&jpg), "{}", jpg.display());
        }
    }

    /// A backup of `n` HEIC photos, `p00` and on, and the folder their JPGs go in.
    fn photos(root: &Path, n: usize) -> PathBuf {
        for i in 0..n {
            put(root, &format!("files/DCIM/p{i:02}.heic"), TWO_COLORS);
        }
        root.join("jpg/files/DCIM")
    }

    /// The names in the folder `dir`, sorted.
    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn after_one_jpg_that_cannot_be_saved_the_others_converted_with_it_still_are() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let jpgs = photos(root, AT_ONCE + 2);
        // A folder that is not empty has the name of the third.
        put(root, "jpg/files/DCIM/p02.jpg/mine.txt", b"mine");

        let said = heic_until(root, &|_| {}, &|| false)
            .unwrap_err()
            .to_string();

        let start = "Saved 7 files as JPG in the backup's jpg folder. Could not save ";
        assert!(said.starts_with(start), "{said}");
        assert!(said.contains("p02.jpg: "), "{said}");
        assert!(said.ends_with(". The rest were not converted."), "{said}");
        // All of the first eight are there, nothing after them, and nothing half written.
        let wanted: Vec<String> = (0..AT_ONCE).map(|i| format!("p{i:02}.jpg")).collect();
        assert_eq!(names_in(&jpgs), wanted);
        for name in wanted.iter().filter(|n| *n != "p02.jpg") {
            assert!(ends_whole(&jpgs.join(name)), "{name}");
        }
        assert_eq!(names_in(&jpgs.join("p02.jpg")), ["mine.txt"]);
    }

    #[test]
    fn a_drive_that_fails_ends_the_conversion_at_once() {
        for after in [crate::disk::After::Works, crate::disk::After::Fails] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let jpgs = photos(root, 5);

            // A save has four steps: the second one fails.
            let (said, cut) =
                crate::disk::cut_off(4, after, || heic_until(root, &|_| {}, &|| false));

            assert!(cut);
            let said = said.unwrap_err().to_string();
            assert!(said.starts_with("Saved 1 file as JPG"), "{said}");
            assert!(said.contains("p01.jpg: a test cut"), "{said}");
            assert!(said.ends_with(". The rest were not converted."), "{said}");
            assert_eq!(names_in(&jpgs), ["p00.jpg"]);
        }
    }

    #[test]
    fn only_a_reason_of_one_file_s_lets_the_next_be_saved() {
        use std::io::{Error, ErrorKind};
        assert!(only_this_file(&ErrorKind::PermissionDenied.into()));
        assert!(only_this_file(&ErrorKind::IsADirectory.into()));
        for kind in [
            ErrorKind::StorageFull,
            ErrorKind::ReadOnlyFilesystem,
            ErrorKind::NotFound,
            ErrorKind::Other,
        ] {
            assert!(!only_this_file(&kind.into()), "{kind}");
        }
        let locked = JobError::Locked.into_io(ErrorKind::PermissionDenied);
        assert!(!only_this_file(&locked));
        // Windows' own numbers: open in another program, then a full drive (two ways), one
        // that is write-protected, not ready, gone, and a folder that went with it.
        #[cfg(windows)]
        {
            assert!(only_this_file(&Error::from_raw_os_error(32)));
            for gone in [112, 39, 19, 21, 1167, 3] {
                assert!(!only_this_file(&Error::from_raw_os_error(gone)), "{gone}");
            }
        }
        #[cfg(not(windows))]
        assert!(!only_this_file(&Error::from_raw_os_error(28)));
    }

    #[test]
    fn stop_is_asked_between_the_saves_of_photos_converted_together() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let jpgs = photos(root, 5);

        // Stop is pressed while the second JPG is saved.
        let said = heic_until(root, &|_| {}, &|| jpgs.join("p01.jpg").exists()).unwrap();

        assert_eq!(
            said,
            "You stopped converting. Saved 2 files as JPG in the backup's jpg folder."
        );
        assert_eq!(names_in(&jpgs), ["p00.jpg", "p01.jpg"]);
    }

    #[test]
    fn a_photo_grown_past_the_limit_since_it_was_listed_is_not_read_whole() {
        let dir = tempfile::tempdir().unwrap();
        let photo = put(dir.path(), "files/DCIM/p.heic", &[7; 20]);

        assert!(read_at_most(&photo, 19, 10).unwrap().is_none());
        assert_eq!(*read_at_most(&photo, 20, 10).unwrap().unwrap(), [7; 20]);
    }

    /// `photo` with an empty `mdat` box of `n` bytes added at its end: as much more image data
    /// as a large photo has, without changing its picture.
    fn with_image_data(photo: &[u8], n: usize) -> Vec<u8> {
        let mut out = photo.to_vec();
        out.extend_from_slice(&u32::try_from(n + 8).unwrap().to_be_bytes());
        out.extend_from_slice(b"mdat");
        out.resize(out.len() + n, 0);
        out
    }

    #[test]
    fn a_photo_with_more_than_16_mib_of_image_data_is_converted() {
        let big = with_image_data(TWO_COLORS, 17 * 1024 * 1024);

        assert!(pixel_bytes(&big) > 0);
        let (jpg, kept) = to_jpg_bytes(&big).unwrap();
        assert!(kept);
        assert_eq!(image::load_from_memory(&jpg).unwrap().width(), 32);
    }

    #[test]
    fn the_memory_a_photo_takes_is_read_from_its_header() {
        assert!(pixel_bytes(TWO_COLORS) > 0);
        assert_eq!(pixel_bytes(b"not a picture"), 0);
        assert_eq!(Work::Unread.memory(), 0);
        let read = Work::Convert(zeroize::Zeroizing::new(TWO_COLORS.to_vec()));
        assert_eq!(
            read.memory(),
            TWO_COLORS.len() as u64 + pixel_bytes(TWO_COLORS)
        );
    }

    /// Timing runs: `cargo speed`.
    mod speed {
        use super::*;

        /// 200 photos converted. The only photo in the repo is a tiny one, so this shows the
        /// work around each photo more than the decoding of a real phone photo.
        #[test]
        #[ignore = "timing run"]
        fn heic_of_200_small_photos() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            for i in 0..200 {
                put(root, &format!("files/DCIM/{i:03}.heic"), TWO_COLORS);
            }

            let started = std::time::Instant::now();
            let msg = heic_until(root, &|_| {}, &|| false).unwrap();
            let took = started.elapsed();

            assert!(msg.starts_with("Saved 200 files"), "{msg}");
            println!("heic: 200 small photos in {took:?}");
        }
    }
}
